//! `reprise`: runs a profile against a Monogram Core from the command line.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};

use reprise_core::device::{self, Device, DeviceEvent};
use reprise_core::engine::{describe_midi, Engine, EngineEvent};
use reprise_core::layout::{read_controls, Layout};
use reprise_core::midi::{self, MidiSink};
use reprise_core::profile::{Profile, Route, DEFAULT_PROFILE_JSON};
use reprise_core::protocol::{DeviceMsg, HostMsg, VersionInfo};

#[derive(Parser)]
#[command(name = "reprise", version, about = "Open-source driver for the Monogram Creative Console")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the controller's serial port and this computer's MIDI ports
    Ports,
    /// Connect and show the firmware version and the attached modules
    Info {
        /// Serial port to use instead of searching for the Core
        #[arg(long)]
        port: Option<String>,
    },
    /// Print what the controls report while you move them
    Monitor {
        #[arg(long)]
        port: Option<String>,
        /// Stop by itself after this many seconds
        #[arg(long)]
        seconds: Option<u64>,
    },
    /// Run a profile: control movement becomes MIDI
    Run {
        /// Profile file; the built-in expression profile when left out
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Name of the MIDI port to send to (computer route only)
        #[arg(long, default_value = "Reprise")]
        midi_out: String,
        /// Where the MIDI is produced, overriding the profile: core or computer
        #[arg(long, value_parser = ["core", "computer"])]
        route: Option<String>,
        #[arg(long)]
        port: Option<String>,
        /// Print every MIDI message the computer sends
        #[arg(short, long)]
        verbose: bool,
        /// Leave the module LEDs alone
        #[arg(long)]
        no_leds: bool,
        /// Stop by itself after this many seconds
        #[arg(long)]
        seconds: Option<u64>,
    },
    /// Check a profile file for mistakes
    Check { profile: PathBuf },
    /// Test the controller connection and the MIDI output
    Doctor {
        #[arg(long, default_value = "Reprise")]
        midi_out: String,
        #[arg(long)]
        port: Option<String>,
    },
    /// Print the built-in profile, as a starting point for your own
    DefaultProfile,
    /// Write a Cubase MIDI Remote script for a profile
    ExportCubase {
        profile: PathBuf,
        /// MIDI port the computer route sends on
        #[arg(long, default_value = "Reprise")]
        midi_out: String,
        /// Output file; printed when left out
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Send a test controller (CC 119, channel 16) twice a second
    MidiPing {
        #[arg(long, default_value = "Reprise")]
        midi_out: String,
        #[arg(long, default_value_t = 10)]
        seconds: u64,
    },
    /// Print what arrives on a MIDI input
    MidiListen {
        #[arg(default_value = "Reprise")]
        name: String,
        #[arg(long, default_value_t = 5)]
        seconds: u64,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Ports => ports(),
        Command::Info { port } => info(port),
        Command::Monitor { port, seconds } => monitor(port, seconds),
        Command::Run { profile, midi_out, route, port, verbose, no_leds, seconds } => {
            run(profile, &midi_out, route.as_deref(), port, verbose, !no_leds, seconds)
        }
        Command::Check { profile } => check(&profile),
        Command::Doctor { midi_out, port } => doctor(&midi_out, port),
        Command::DefaultProfile => {
            print!("{DEFAULT_PROFILE_JSON}");
            Ok(())
        }
        Command::ExportCubase { profile, midi_out, out } => export_cubase(&profile, &midi_out, out),
        Command::MidiPing { midi_out, seconds } => midi_ping(&midi_out, seconds),
        Command::MidiListen { name, seconds } => midi_listen(&name, seconds),
    }
}

fn export_cubase(path: &std::path::Path, midi_out: &str, out: Option<PathBuf>) -> Result<()> {
    let profile = Profile::load(path)?;
    let port = reprise_core::cubase::port_name(&profile, midi_out);
    let script = reprise_core::cubase::script(&profile, &port);
    match out {
        Some(out) => {
            std::fs::write(&out, script)?;
            println!(
                "Wrote {}. Cubase looks for it in Documents\\{}",
                out.display(),
                reprise_core::cubase::script_path().display()
            );
        }
        None => print!("{script}"),
    }
    Ok(())
}

fn midi_ping(midi_out: &str, seconds: u64) -> Result<()> {
    let mut sink = midi::open_output(midi_out)?;
    println!("Sending on {}", sink.describe());
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut value = 0u8;
    while Instant::now() < until {
        sink.send(&[0xBF, 119, value])?;
        value = (value + 1) % 128;
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("Sent {value} message(s).");
    Ok(())
}

fn midi_listen(name: &str, seconds: u64) -> Result<()> {
    println!("Listening on \"{name}\" for {seconds} s...");
    let seen = midi::listen(name, Duration::from_secs(seconds))?;
    for (at, bytes) in &seen {
        println!("  {:>6.0} ms  {}", at.as_secs_f64() * 1000.0, describe_midi(bytes));
    }
    println!("{} message(s).", seen.len());
    Ok(())
}

fn stop_flag() -> Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    let handler_stop = stop.clone();
    ctrlc::set_handler(move || handler_stop.store(true, Ordering::Relaxed))?;
    Ok(stop)
}

fn print_version(v: &VersionInfo) {
    println!("Firmware {}  (build {} {})", v.version, v.build_info, v.build_machine);
}

fn print_layout(layout: &Layout) {
    for m in &layout.modules {
        let note = if m.kind.verified() { "" } else { "  (untested module type)" };
        println!(
            "  {}{} {}  id {}  type {}{}",
            "  ".repeat(m.depth),
            m.kind.key(),
            m.index,
            m.local_id,
            m.type_id,
            note
        );
    }
}

fn ports() -> Result<()> {
    match device::find_port()? {
        Some(port) => println!("Monogram Core: {port}"),
        None => println!("Monogram Core: not found"),
    }
    println!("MIDI outputs:");
    for name in midi::output_names()? {
        println!("  {name}");
    }
    println!("MIDI inputs:");
    for name in midi::input_names()? {
        println!("  {name}");
    }
    Ok(())
}

/// Waits for the Core's version and layout.
fn handshake(device: &Device, timeout: Duration) -> Result<(VersionInfo, Layout)> {
    let deadline = Instant::now() + timeout;
    let (mut version, mut layout) = (None, None);
    while version.is_none() || layout.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        match device.events().recv_timeout(left) {
            Ok(DeviceEvent::Searching) => println!("Looking for a Monogram Core..."),
            Ok(DeviceEvent::Connected { port }) => println!("Connected on {port}"),
            Ok(DeviceEvent::Message(DeviceMsg::Version(v))) => version = Some(v),
            Ok(DeviceEvent::Message(DeviceMsg::Layout(root))) => layout = Some(Layout::from_root(&root)),
            Ok(DeviceEvent::Disconnected { reason }) => bail!("connection failed: {reason}"),
            Ok(_) => {}
            Err(_) => bail!(
                "no answer from a Monogram Core within {} s. Is it plugged in, and is \
                 Monogram Creator closed? Only one program can use the Core at a time",
                timeout.as_secs()
            ),
        }
    }
    Ok((version.unwrap(), layout.unwrap()))
}

fn info(port: Option<String>) -> Result<()> {
    let device = Device::spawn(port);
    let (version, layout) = handshake(&device, Duration::from_secs(5))?;
    print_version(&version);
    println!("Core id: {:?}", version.mcu_uid);
    println!("Modules:");
    print_layout(&layout);
    Ok(())
}

fn monitor(port: Option<String>, seconds: Option<u64>) -> Result<()> {
    let stop = stop_flag()?;
    let device = Device::spawn(port);
    let (_, mut layout) = handshake(&device, Duration::from_secs(5))?;
    print_layout(&layout);
    println!("Move a control. Ctrl+C to stop.");
    let until = seconds.map(|s| Instant::now() + Duration::from_secs(s));
    while !stop.load(Ordering::Relaxed) && until.is_none_or(|t| Instant::now() < t) {
        match device.events().recv_timeout(Duration::from_millis(100)) {
            Ok(DeviceEvent::Message(DeviceMsg::Layout(root))) => {
                layout = Layout::from_root(&root);
                println!("Layout changed:");
                print_layout(&layout);
            }
            Ok(DeviceEvent::Message(DeviceMsg::Input { events, noop })) => {
                for e in events {
                    let Some(module) = layout.module(e.id) else {
                        continue;
                    };
                    let values: Vec<String> = read_controls(module.kind, &e.v)
                        .into_iter()
                        .map(|(name, value)| format!("{name}={value:?}"))
                        .collect();
                    println!(
                        "{}{} {}  {}   raw {:?}",
                        if noop { "(status) " } else { "" },
                        module.kind.key(),
                        module.index,
                        values.join("  "),
                        e.v
                    );
                }
            }
            Ok(DeviceEvent::Message(DeviceMsg::Error(code))) => println!("Core error {code}"),
            Ok(DeviceEvent::Message(DeviceMsg::Other { key, value })) => println!("{key}: {value}"),
            Ok(DeviceEvent::Disconnected { reason }) => println!("Disconnected: {reason}"),
            Ok(DeviceEvent::Connected { port }) => println!("Connected on {port}"),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

fn check(path: &std::path::Path) -> Result<()> {
    let profile = Profile::load(path)?;
    println!("\"{}\" is valid: {} module(s)", profile.name, profile.modules.len());
    let layers = profile.layer_names();
    if !layers.is_empty() {
        println!("Layers: {}", layers.join(", "));
    }
    Ok(())
}

fn run(
    profile_path: Option<PathBuf>,
    midi_out: &str,
    route: Option<&str>,
    port: Option<String>,
    verbose: bool,
    leds: bool,
    seconds: Option<u64>,
) -> Result<()> {
    let mut profile = match &profile_path {
        Some(path) => Profile::load(path)?,
        None => Profile::builtin(),
    };
    match route {
        Some("core") => profile.route = Route::Core,
        Some("computer") => profile.route = Route::Computer,
        _ => {}
    }
    profile.validate()?;
    println!("Profile: {}", profile.name);

    let mut engine = Engine::new(profile);
    let mut sink: Option<Box<dyn MidiSink>> = None;
    if engine.route() == Route::Computer {
        let opened = midi::open_output(midi_out)?;
        println!("MIDI: shaped on this computer, sent on {}", opened.describe());
        if let Some(caution) = opened.caution() {
            println!("Note: {caution}");
        }
        sink = Some(opened);
    } else {
        println!("MIDI: sent by the Core itself, on its MIDI port \"Monogram MIDI\"");
    }

    let stop = stop_flag()?;
    let device = Device::spawn(port);
    let mut layout_time: Option<u64> = None;
    let until = seconds.map(|s| Instant::now() + Duration::from_secs(s));

    while !stop.load(Ordering::Relaxed) && until.is_none_or(|t| Instant::now() < t) {
        let event = match device.events().recv_timeout(Duration::from_millis(100)) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match event {
            DeviceEvent::Searching => println!("Looking for a Monogram Core..."),
            DeviceEvent::Connected { port } => {
                println!("Connected on {port}");
                layout_time = None;
            }
            DeviceEvent::Disconnected { reason } => println!("Disconnected: {reason}"),
            DeviceEvent::BadFrame(error) => {
                if verbose {
                    println!("Unreadable frame: {error}");
                }
            }
            DeviceEvent::Message(message) => match message {
                DeviceMsg::Version(v) => print_version(&v),
                DeviceMsg::Layout(root) => {
                    let layout = Layout::from_root(&root);
                    println!("Modules:");
                    print_layout(&layout);
                    let ids: Vec<u8> = layout.modules.iter().map(|m| m.local_id).collect();
                    let events = engine.set_layout(layout);
                    for missing in engine.unbound() {
                        println!("Note: the profile has a \"{missing}\" but none is attached");
                    }
                    dispatch(events, &mut sink, &device, verbose, leds)?;
                    // Learn where every control rests before anything moves.
                    for id in ids {
                        device.send(HostMsg::GetState(id));
                    }
                    println!("Running. Ctrl+C to stop.");
                }
                DeviceMsg::LayoutTime(time) => {
                    if verbose {
                        println!("  keepalive answered");
                    }
                    if layout_time.is_some_and(|known| known != time) {
                        device.send(HostMsg::GetLayout);
                    }
                    layout_time = Some(time);
                }
                DeviceMsg::Input { events, noop } => {
                    for e in &events {
                        if verbose {
                            if let Some(module) = engine.layout().module(e.id) {
                                let kind = if noop { "status" } else { "in" };
                                println!("  {kind}: {} {}  {:?}", module.kind.key(), module.index, e.v);
                            }
                        }
                        let out = engine.handle_input(e, noop);
                        dispatch(out, &mut sink, &device, verbose, leds)?;
                    }
                }
                DeviceMsg::Error(code) => println!("Core error {code}"),
                DeviceMsg::Other { key, value } => {
                    if verbose {
                        println!("{key}: {value}");
                    }
                }
            },
        }
    }
    println!("Stopped.");
    Ok(())
}

fn dispatch(
    events: Vec<EngineEvent>,
    sink: &mut Option<Box<dyn MidiSink>>,
    device: &Device,
    verbose: bool,
    leds: bool,
) -> Result<()> {
    for event in events {
        match event {
            EngineEvent::Midi(bytes) => {
                if let Some(sink) = sink {
                    sink.send(&bytes)?;
                }
                if verbose {
                    println!("  {}", describe_midi(&bytes));
                }
            }
            EngineEvent::Device(message) => {
                let is_led = matches!(message, HostMsg::SetModule { .. });
                if verbose && !is_led {
                    println!("  to Core: {message:?}");
                }
                if leds || !is_led {
                    device.send(message);
                }
            }
            EngineEvent::LayerChanged(layer) => match layer {
                Some(name) => println!("Layer: {name}"),
                None => println!("Layer: base"),
            },
        }
    }
    Ok(())
}

fn doctor(midi_out: &str, port: Option<String>) -> Result<()> {
    let mut problems = 0;

    println!("1. Controller");
    let device = Device::spawn(port);
    match handshake(&device, Duration::from_secs(5)) {
        Ok((version, layout)) => {
            print!("   ");
            print_version(&version);
            print_layout(&layout);
        }
        Err(error) => {
            problems += 1;
            println!("   PROBLEM: {error:#}");
        }
    }
    drop(device);

    println!("2. MIDI output \"{midi_out}\"");
    match midi::open_output(midi_out) {
        Ok(mut sink) => {
            println!("   Using {}", sink.describe());
            println!("   (Only the computer route needs this port; the Core route does not.)");
            match midi::loopback_check(sink.as_mut(), midi_out) {
                Ok(took) => println!(
                    "   A test message came back on the MIDI input \"{midi_out}\" in {:.1} ms",
                    took.as_secs_f64() * 1000.0
                ),
                Err(error) => {
                    problems += 1;
                    println!("   PROBLEM: {error:#}");
                }
            }
        }
        Err(error) => {
            problems += 1;
            println!("   PROBLEM: {error:#}");
        }
    }

    if problems > 0 {
        bail!("{problems} problem(s) found");
    }
    println!("All good. In your DAW, enable the MIDI input \"{midi_out}\".");
    Ok(())
}
