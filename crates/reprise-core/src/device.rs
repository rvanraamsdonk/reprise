//! The serial connection to the Core.
//!
//! One background thread owns the port. It finds the Core by its USB ids,
//! reconnects when the cable is pulled, and sends a keepalive every two
//! seconds like the original software did.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serialport::SerialPortType;

use crate::protocol::{self, Deframer, DeviceMsg, HostMsg};

const KEEPALIVE: Duration = Duration::from_millis(2000);
const RETRY: Duration = Duration::from_millis(1000);
const POLL: Duration = Duration::from_millis(1);
/// Pause after each message to the Core. The original software waited one
/// timer tick, which on Windows is far longer than its nominal 1 ms.
const WRITE_GAP: Duration = Duration::from_millis(10);

/// A low-priority message (display rows) and the batch it belongs to.
type Bulk = (u64, HostMsg);

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceEvent {
    /// No Core is plugged in; the search goes on.
    Searching,
    Connected {
        port: String,
    },
    Message(DeviceMsg),
    /// A frame that could not be decoded.
    BadFrame(String),
    Disconnected {
        reason: String,
    },
}

/// How long to wait for the Core to answer the first questions before
/// asking again. Right after the port opens, macOS was seen to lose them.
const HANDSHAKE_RETRY: Duration = Duration::from_millis(700);
/// Pause between opening the port and the first message.
const OPEN_SETTLE: Duration = Duration::from_millis(50);

/// Finds the serial port of a plugged-in Core.
pub fn find_port() -> Result<Option<String>> {
    let ports = serialport::available_ports().context("cannot list serial ports")?;
    let names: Vec<String> = ports
        .into_iter()
        .filter_map(|p| match p.port_type {
            SerialPortType::UsbPort(usb) if usb.vid == protocol::USB_VID && usb.pid == protocol::USB_PID => {
                Some(p.port_name)
            }
            _ => None,
        })
        .collect();
    Ok(pick_port(names))
}

/// On macOS each serial device has a "tty." and a "cu." node; opening the
/// "tty." one can wait for a carrier signal the Core never raises.
fn pick_port(names: Vec<String>) -> Option<String> {
    names.iter().find(|n| n.contains("/cu.")).cloned().or_else(|| names.into_iter().next())
}

pub struct Device {
    events: Receiver<DeviceEvent>,
    commands: Sender<HostMsg>,
    bulk: Sender<Bulk>,
    batch: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Device {
    /// Starts the connection thread. `port` overrides the automatic search.
    pub fn spawn(port: Option<String>) -> Self {
        let (event_tx, events) = mpsc::channel();
        let (commands, command_rx) = mpsc::channel();
        let (bulk, bulk_rx) = mpsc::channel();
        let batch = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let queues = Queues { commands: command_rx, bulk: bulk_rx, batch: batch.clone() };
        let thread_stop = stop.clone();
        let thread = thread::Builder::new()
            .name("reprise-device".into())
            .spawn(move || run(port, event_tx, queues, thread_stop))
            .expect("cannot start device thread");
        Device { events, commands, bulk, batch, stop, thread: Some(thread) }
    }

    /// Queues a batch of low-priority messages, such as a display image.
    /// They go out only while no ordinary message waits, and a newer batch
    /// cancels what is left of an older one.
    pub fn send_batch(&self, messages: Vec<HostMsg>) {
        let id = self.batch.fetch_add(1, Ordering::Relaxed) + 1;
        for message in messages {
            let _ = self.bulk.send((id, message));
        }
    }

    pub fn events(&self) -> &Receiver<DeviceEvent> {
        &self.events
    }

    /// Queues a message for the Core. Dropped silently while disconnected.
    pub fn send(&self, msg: HostMsg) {
        let _ = self.commands.send(msg);
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn pause(stop: &AtomicBool, total: Duration) {
    let until = Instant::now() + total;
    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(25));
    }
}

struct Queues {
    commands: Receiver<HostMsg>,
    bulk: Receiver<Bulk>,
    batch: Arc<AtomicU64>,
}

impl Queues {
    /// The next message to send: ordinary ones first, then the current batch.
    fn next(&self) -> Option<HostMsg> {
        if let Ok(message) = self.commands.try_recv() {
            return Some(message);
        }
        while let Ok((id, message)) = self.bulk.try_recv() {
            // Read the current batch for each message: one queued while this
            // loop runs is newer, not stale.
            if id >= self.batch.load(Ordering::Relaxed) {
                return Some(message);
            }
        }
        None
    }

    fn drain(&self) {
        while self.commands.try_recv().is_ok() {}
        while self.bulk.try_recv().is_ok() {}
    }
}

fn run(port_override: Option<String>, events: Sender<DeviceEvent>, queues: Queues, stop: Arc<AtomicBool>) {
    let mut searching_reported = false;
    while !stop.load(Ordering::Relaxed) {
        let port = match port_override.clone() {
            Some(port) => Some(port),
            None => find_port().unwrap_or(None),
        };
        let Some(port) = port else {
            if !searching_reported {
                searching_reported = true;
                if events.send(DeviceEvent::Searching).is_err() {
                    return;
                }
            }
            pause(&stop, RETRY);
            continue;
        };
        searching_reported = false;

        // Commands queued while disconnected belong to a layout that is gone.
        queues.drain();

        if let Err(error) = session(&port, &events, &queues, &stop) {
            let reason = format!("{error:#}");
            if events.send(DeviceEvent::Disconnected { reason }).is_err() {
                return;
            }
        }
        pause(&stop, RETRY);
    }
}

fn session(port_name: &str, events: &Sender<DeviceEvent>, queues: &Queues, stop: &AtomicBool) -> Result<()> {
    let mut port = serialport::new(port_name, protocol::BAUD_RATE)
        .timeout(Duration::from_millis(100))
        .open()
        .with_context(|| format!("cannot open {port_name}"))?;
    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);

    if events.send(DeviceEvent::Connected { port: port_name.to_owned() }).is_err() {
        return Ok(());
    }
    thread::sleep(OPEN_SETTLE);
    let ask = |port: &mut Box<dyn serialport::SerialPort>| -> Result<()> {
        port.write_all(&HostMsg::GetVersion.encode())?;
        thread::sleep(WRITE_GAP);
        port.write_all(&HostMsg::GetLayout.encode())?;
        Ok(())
    };
    ask(&mut port)?;
    let mut asked = Instant::now();
    let mut answered = false;

    let mut deframer = Deframer::new();
    let mut buffer = [0u8; 4096];
    let mut last_keepalive = Instant::now();
    let mut last_write = Instant::now();
    let mut gap = WRITE_GAP;

    while !stop.load(Ordering::Relaxed) {
        // Reading only what is already waiting keeps the read from blocking,
        // whatever timeout rules the platform applies.
        let waiting = port.bytes_to_read().context("serial port lost")? as usize;
        if waiting > 0 {
            let n = waiting.min(buffer.len());
            port.read_exact(&mut buffer[..n]).context("serial read failed")?;
            for payload in deframer.push(&buffer[..n]) {
                let outcome = match protocol::decode(&payload) {
                    Ok(messages) => messages.into_iter().try_for_each(|m| {
                        answered |= matches!(m, DeviceMsg::Layout(_));
                        events.send(DeviceEvent::Message(m))
                    }),
                    Err(error) => events.send(DeviceEvent::BadFrame(format!("{error:#}"))),
                };
                if outcome.is_err() {
                    return Ok(());
                }
            }
        }

        // One message at a time with a pause after each: the Core drops
        // commands that arrive back to back.
        if !answered && asked.elapsed() >= HANDSHAKE_RETRY && last_write.elapsed() >= gap {
            ask(&mut port).context("serial write failed")?;
            asked = Instant::now();
            last_write = Instant::now();
        }
        if last_write.elapsed() >= gap {
            if last_keepalive.elapsed() >= KEEPALIVE {
                port.write_all(&HostMsg::GetCheck.encode()).context("serial write failed")?;
                last_keepalive = Instant::now();
                last_write = Instant::now();
                gap = WRITE_GAP;
            } else if let Some(command) = queues.next() {
                port.write_all(&command.encode()).context("serial write failed")?;
                last_write = Instant::now();
                gap = command.gap();
            }
        }

        if waiting == 0 {
            thread::sleep(POLL);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::pick_port;

    #[test]
    fn callout_node_is_preferred() {
        let names = vec!["/dev/tty.usbmodem1".to_owned(), "/dev/cu.usbmodem1".to_owned()];
        assert_eq!(pick_port(names).as_deref(), Some("/dev/cu.usbmodem1"));
        assert_eq!(pick_port(vec!["COM4".to_owned()]).as_deref(), Some("COM4"));
        assert_eq!(pick_port(vec![]), None);
    }
}
