//! MIDI output.
//!
//! Shaped values leave the computer through a MIDI port that a DAW can open
//! as an input. On macOS and Linux Reprise creates that port itself. On
//! Windows it uses, in this order:
//!
//! 1. an existing MIDI output with the wanted name (for example a loopMIDI
//!    port the user made), or
//! 2. a port created on the fly through the teVirtualMIDI driver, when that
//!    driver is installed (it comes with loopMIDI). Reprise does not ship
//!    the driver.

use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use anyhow::Context;
use anyhow::{anyhow, bail, Result};
use midir::{MidiInput, MidiOutput, MidiOutputConnection};

const CLIENT_NAME: &str = "Reprise";

pub trait MidiSink: Send {
    fn send(&mut self, bytes: &[u8]) -> Result<()>;
    /// How the port was obtained, for the user.
    fn describe(&self) -> String;
    /// Something the user should know before relying on this port.
    fn caution(&self) -> Option<String> {
        None
    }
}

struct MidirSink {
    connection: MidiOutputConnection,
    description: String,
    /// A MIDI output of the same name that ignores what it gets. Cubase's
    /// MIDI Remote finds a device by an input and output pair.
    _partner: Option<midir::MidiInputConnection<()>>,
}

impl MidiSink for MidirSink {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.connection.send(bytes).map_err(|e| anyhow!("MIDI send failed: {e}"))
    }
    fn describe(&self) -> String {
        self.description.clone()
    }
}

pub fn output_names() -> Result<Vec<String>> {
    let out = MidiOutput::new(CLIENT_NAME).map_err(|e| anyhow!("MIDI is not available: {e}"))?;
    Ok(out.ports().iter().filter_map(|p| out.port_name(p).ok()).collect())
}

pub fn input_names() -> Result<Vec<String>> {
    let input = MidiInput::new(CLIENT_NAME).map_err(|e| anyhow!("MIDI is not available: {e}"))?;
    Ok(input.ports().iter().filter_map(|p| input.port_name(p).ok()).collect())
}

/// Picks the port whose name equals `wanted`, else the first containing it.
fn best_match(names: &[String], wanted: &str) -> Option<usize> {
    let wanted = wanted.to_lowercase();
    names
        .iter()
        .position(|n| n.to_lowercase() == wanted)
        .or_else(|| names.iter().position(|n| n.to_lowercase().contains(&wanted)))
}

fn open_existing(name: &str) -> Result<Option<Box<dyn MidiSink>>> {
    let out = MidiOutput::new(CLIENT_NAME).map_err(|e| anyhow!("MIDI is not available: {e}"))?;
    let ports = out.ports();
    let names: Vec<String> = ports.iter().map(|p| out.port_name(p).unwrap_or_default()).collect();
    let Some(index) = best_match(&names, name) else {
        return Ok(None);
    };
    let connection = out
        .connect(&ports[index], "reprise-out")
        .map_err(|e| anyhow!("cannot open MIDI output \"{}\": {e}", names[index]))?;
    Ok(Some(Box::new(MidirSink {
        connection,
        description: format!("existing MIDI port \"{}\"", names[index]),
        _partner: None,
    })))
}

#[cfg(unix)]
fn open_virtual(name: &str) -> Result<Box<dyn MidiSink>> {
    use midir::os::unix::{VirtualInput, VirtualOutput};
    let out = MidiOutput::new(CLIENT_NAME).map_err(|e| anyhow!("MIDI is not available: {e}"))?;
    let connection =
        out.create_virtual(name).map_err(|e| anyhow!("cannot create virtual MIDI port \"{name}\": {e}"))?;
    let partner =
        MidiInput::new(CLIENT_NAME).ok().and_then(|input| input.create_virtual(name, |_, _, _| {}, ()).ok());
    Ok(Box::new(MidirSink {
        connection,
        description: format!("virtual MIDI port \"{name}\""),
        _partner: partner,
    }))
}

#[cfg(windows)]
fn open_virtual(name: &str) -> Result<Box<dyn MidiSink>> {
    let port = te_virtual::Port::create(name).with_context(|| {
        format!(
            "no MIDI port named \"{name}\" exists and one could not be created. \
             Install loopMIDI (it brings the teVirtualMIDI driver), or create a \
             loopMIDI port called \"{name}\""
        )
    })?;
    Ok(Box::new(port))
}

/// Opens the MIDI output a DAW will see as the input called `name`.
pub fn open_output(name: &str) -> Result<Box<dyn MidiSink>> {
    if let Some(sink) = open_existing(name)? {
        return Ok(sink);
    }
    open_virtual(name)
}

/// Collects everything arriving on the MIDI input called `name` for a while.
pub fn listen(name: &str, duration: Duration) -> Result<Vec<(Duration, Vec<u8>)>> {
    let mut input = MidiInput::new(CLIENT_NAME).map_err(|e| anyhow!("MIDI is not available: {e}"))?;
    input.ignore(midir::Ignore::None);
    let ports = input.ports();
    let names: Vec<String> = ports.iter().map(|p| input.port_name(p).unwrap_or_default()).collect();
    let Some(index) = best_match(&names, name) else {
        bail!("no MIDI input called \"{name}\" (inputs: {})", names.join(", "));
    };
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let _connection = input
        .connect(
            &ports[index],
            "reprise-listen",
            move |_, bytes, _| {
                let _ = tx.send(bytes.to_vec());
            },
            (),
        )
        .map_err(|e| anyhow!("cannot open MIDI input \"{}\": {e}", names[index]))?;
    let started = Instant::now();
    let mut seen = Vec::new();
    while let Some(left) = duration.checked_sub(started.elapsed()) {
        match rx.recv_timeout(left) {
            Ok(bytes) => seen.push((started.elapsed(), bytes)),
            Err(_) => break,
        }
    }
    Ok(seen)
}

/// Sends a few messages through `sink` and waits for them on the MIDI input
/// called `name`. Returns how long the round trip took.
pub fn loopback_check(sink: &mut dyn MidiSink, name: &str) -> Result<Duration> {
    let mut input = MidiInput::new(CLIENT_NAME).map_err(|e| anyhow!("MIDI is not available: {e}"))?;
    input.ignore(midir::Ignore::All);
    // A port created a moment ago can take a little while to show up.
    let appear_by = Instant::now() + Duration::from_millis(3000);
    let (ports, names, index) = loop {
        let ports = input.ports();
        let names: Vec<String> = ports.iter().map(|p| input.port_name(p).unwrap_or_default()).collect();
        if let Some(index) = best_match(&names, name) {
            break (ports, names, index);
        }
        if Instant::now() >= appear_by {
            bail!(
                "no MIDI input called \"{name}\" is visible (inputs: {}; outputs: {})",
                names.join(", "),
                output_names().unwrap_or_default().join(", ")
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let _connection = input
        .connect(
            &ports[index],
            "reprise-check",
            move |_, bytes, _| {
                let _ = tx.send(bytes.to_vec());
            },
            (),
        )
        .map_err(|e| anyhow!("cannot open MIDI input \"{}\": {e}", names[index]))?;

    // Controller 119 on channel 16 is unassigned in the MIDI standard. The
    // value counts up so that a reply can be matched to its send time; a
    // freshly opened input can miss the first message or two.
    let deadline = Instant::now() + Duration::from_millis(3000);
    let mut sent_at: Vec<Instant> = Vec::new();
    while Instant::now() < deadline && sent_at.len() < 100 {
        sink.send(&[0xBF, 119, sent_at.len() as u8])?;
        sent_at.push(Instant::now());
        let wait_until = Instant::now() + Duration::from_millis(100);
        loop {
            let left = wait_until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(bytes) if bytes.len() == 3 && bytes[0] == 0xBF && bytes[1] == 119 => {
                    if let Some(at) = sent_at.get(bytes[2] as usize) {
                        return Ok(at.elapsed());
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    bail!("sent {} test messages but none arrived on the MIDI input \"{}\"", sent_at.len(), names[index])
}

#[cfg(windows)]
mod te_virtual {
    //! Runtime binding to the teVirtualMIDI driver's user-mode library.

    use std::ffi::c_void;

    use anyhow::{bail, Context, Result};
    use libloading::Library;

    use super::MidiSink;

    #[cfg(target_pointer_width = "64")]
    const DLL: &str = "teVirtualMIDI64.dll";
    #[cfg(target_pointer_width = "32")]
    const DLL: &str = "teVirtualMIDI32.dll";

    /// Create only the side other programs read from.
    const FLAG_INSTANTIATE_TX_ONLY: u32 = 8;
    const MAX_SYSEX: u32 = 65535;

    type CreateFn = unsafe extern "system" fn(
        name: *const u16,
        callback: *const c_void,
        callback_instance: usize,
        max_sysex_length: u32,
        flags: u32,
    ) -> *mut c_void;
    type SendFn = unsafe extern "system" fn(port: *mut c_void, data: *const u8, length: u32) -> i32;
    type CloseFn = unsafe extern "system" fn(port: *mut c_void);

    pub struct Port {
        handle: *mut c_void,
        send: SendFn,
        close: CloseFn,
        name: String,
        // Keeps the function pointers above valid.
        _library: Library,
    }

    // The driver library allows calls from any thread; the handle is only
    // used through `&mut self`.
    unsafe impl Send for Port {}

    impl Port {
        pub fn create(name: &str) -> Result<Self> {
            // SAFETY: loading a system library by name; its initialisers are
            // those of the installed driver package.
            let library = unsafe { Library::new(DLL) }
                .with_context(|| format!("the teVirtualMIDI driver ({DLL}) is not installed"))?;
            // SAFETY: the signatures match the driver's published C header.
            let (create, send, close) = unsafe {
                (
                    *library.get::<CreateFn>(b"virtualMIDICreatePortEx2\0")?,
                    *library.get::<SendFn>(b"virtualMIDISendData\0")?,
                    *library.get::<CloseFn>(b"virtualMIDIClosePort\0")?,
                )
            };
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: `wide` is a valid NUL-terminated string for the call.
            let handle =
                unsafe { create(wide.as_ptr(), std::ptr::null(), 0, MAX_SYSEX, FLAG_INSTANTIATE_TX_ONLY) };
            if handle.is_null() {
                bail!(
                    "the teVirtualMIDI driver refused to create \"{name}\": {}",
                    std::io::Error::last_os_error()
                );
            }
            Ok(Port { handle, send, close, name: name.to_owned(), _library: library })
        }
    }

    impl MidiSink for Port {
        fn send(&mut self, bytes: &[u8]) -> Result<()> {
            // SAFETY: handle is live until drop; pointer and length describe `bytes`.
            let ok = unsafe { (self.send)(self.handle, bytes.as_ptr(), bytes.len() as u32) };
            if ok == 0 {
                bail!("MIDI send failed: {}", std::io::Error::last_os_error());
            }
            Ok(())
        }

        fn describe(&self) -> String {
            format!("virtual MIDI port \"{}\" (teVirtualMIDI driver)", self.name)
        }

        fn caution(&self) -> Option<String> {
            Some(format!(
                "this port was created on the fly, which was seen to stay silent under the \
                 new Windows MIDI Service. If your DAW hears nothing, create a loopMIDI port \
                 named \"{}\" and start Reprise again, or run `reprise doctor`",
                self.name
            ))
        }
    }

    impl Drop for Port {
        fn drop(&mut self) {
            // SAFETY: handle came from the create call and is closed once.
            unsafe { (self.close)(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::best_match;

    #[test]
    fn exact_name_wins_over_a_partial_one() {
        let names = vec!["Reprise 2".to_owned(), "reprise".to_owned()];
        assert_eq!(best_match(&names, "Reprise"), Some(1));
        assert_eq!(best_match(&names, "prise 2"), Some(0));
        assert_eq!(best_match(&names, "loopMIDI"), None);
    }
}
