//! The live runtime: one thread that owns the controller, the engine and the
//! MIDI port, and publishes what it sees for the configuration window.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use reprise_core::device::{Device, DeviceEvent};

use crate::demo::{Demo, Link};
use reprise_core::display::{self, Screen};
use reprise_core::engine::{describe_midi, Engine, EngineEvent, ProfileTarget};
use reprise_core::layout::Layout;
use reprise_core::midi::{self, MidiSink};
use reprise_core::profile::{Profile, Route};
use reprise_core::protocol::{DeviceMsg, HostMsg};
use serde::Serialize;

use crate::focus;
use crate::store::{Settings, Store};

const RECENT: usize = 40;
const MIDI_RETRY: Duration = Duration::from_secs(5);
const FOCUS_POLL: Duration = Duration::from_millis(500);
/// Wait this long after the last change before redrawing the display.
const DISPLAY_SETTLE: Duration = Duration::from_millis(400);
/// After a new layout the Core reports modules one by one; let it settle.
const DISPLAY_SETTLE_LAYOUT: Duration = Duration::from_millis(2500);

pub enum Command {
    /// Use this profile now (after an edit or a switch).
    Apply {
        file: String,
        profile: Profile,
    },
    Settings(Settings),
    /// The profile list on disk changed.
    ProfilesChanged,
    /// Draw the display again.
    Redraw,
    /// On: use the controller. Off: let go of it, without quitting.
    Power(bool),
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModuleInfo {
    pub id: u8,
    pub kind: &'static str,
    pub index: usize,
    pub depth: usize,
    /// Local id of the module it plugs into, and on which connector.
    pub parent: Option<(u8, usize)>,
    /// Whether this module type was checked on hardware.
    pub verified: bool,
    pub controls: &'static [&'static str],
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ControlInfo {
    pub module: u8,
    pub control: &'static str,
    pub position: Option<f32>,
    pub pressed: bool,
    pub values: Vec<u16>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Recent {
    /// Milliseconds since the runtime started.
    pub at: u64,
    pub text: String,
}

/// Everything the window shows about the running state.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct Live {
    /// "searching", "connected" or "off".
    pub connection: String,
    pub port: Option<String>,
    pub firmware: Option<String>,
    pub modules: Vec<ModuleInfo>,
    pub controls: Vec<ControlInfo>,
    /// "core" or "computer".
    pub route: String,
    pub active: String,
    pub profile_name: String,
    /// Profile modules with nothing attached to match.
    pub unbound: Vec<String>,
    pub midi_port: Option<String>,
    pub midi_error: Option<String>,
    pub midi_caution: Option<String>,
    /// MIDI the computer sent, newest last.
    pub recent: VecDeque<Recent>,
    /// The latest raw report of each module type not yet checked on
    /// hardware, by module id, as hex bytes.
    pub raw: std::collections::BTreeMap<u8, String>,
    /// The program in front, when following programs.
    pub foreground: Option<String>,
    pub last_error: Option<String>,
    pub revision: u64,
}

#[derive(Clone)]
pub struct Handle {
    live: Arc<Mutex<Live>>,
    commands: Sender<Command>,
}

impl Handle {
    pub fn live(&self) -> Live {
        self.live.lock().map(|l| l.clone()).unwrap_or_default()
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

/// Starts the runtime with the store's remembered profile.
/// With `demo`, a pretend controller stands in for the real one.
pub fn start(store: Arc<Store>, demo: bool) -> anyhow::Result<Handle> {
    let (file, profile) = store.initial()?;
    let live = Arc::new(Mutex::new(Live { connection: "searching".into(), ..Live::default() }));
    let (commands, command_rx) = mpsc::channel();
    let thread_live = live.clone();
    thread::Builder::new().name("reprise-runtime".into()).spawn(move || {
        let mut runtime = Runtime::new(store, file, profile, thread_live, command_rx, demo);
        runtime.run();
    })?;
    Ok(Handle { live, commands })
}

struct Runtime {
    store: Arc<Store>,
    settings: Settings,
    file: String,
    engine: Engine,
    device: Link,
    sink: Option<Box<dyn MidiSink>>,
    sink_tried: Option<Instant>,
    live: Arc<Mutex<Live>>,
    commands: Receiver<Command>,
    started: Instant,
    connected: bool,
    port: Option<String>,
    firmware: Option<String>,
    layout_time: Option<u64>,
    display_due: Option<Instant>,
    display_drawn: bool,
    focus_checked: Instant,
    foreground: Option<String>,
    /// Profiles that name programs, refreshed when the list changes.
    app_profiles: Vec<(String, Vec<String>)>,
    recent: VecDeque<Recent>,
    raw: std::collections::BTreeMap<u8, String>,
    last_error: Option<String>,
    revision: u64,
    demo: bool,
    off: bool,
}

impl Runtime {
    fn new(
        store: Arc<Store>,
        file: String,
        profile: Profile,
        live: Arc<Mutex<Live>>,
        commands: Receiver<Command>,
        demo: bool,
    ) -> Self {
        let settings = store.settings();
        let mut runtime = Runtime {
            settings,
            file,
            engine: Engine::new(on_computer(profile)),
            device: if demo { Link::Demo(Demo::new()) } else { Link::Device(Device::spawn(None)) },
            sink: None,
            sink_tried: None,
            live,
            commands,
            started: Instant::now(),
            connected: false,
            port: None,
            firmware: None,
            layout_time: None,
            display_due: None,
            display_drawn: false,
            focus_checked: Instant::now(),
            foreground: None,
            app_profiles: Vec::new(),
            recent: VecDeque::new(),
            raw: Default::default(),
            last_error: None,
            revision: 0,
            demo,
            off: false,
            store,
        };
        runtime.refresh_app_profiles();
        runtime
    }

    fn run(&mut self) {
        loop {
            if let Some(event) = self.device.recv(Duration::from_millis(15)) {
                self.device_event(event);
            }
            // Take everything else that is already waiting before publishing.
            while let Some(event) = self.device.try_recv() {
                self.device_event(event);
            }
            while let Ok(command) = self.commands.try_recv() {
                self.command(command);
            }
            self.ensure_midi();
            self.follow_focus();
            self.maybe_draw();
            self.publish();
        }
    }

    fn error(&mut self, text: String) {
        self.last_error = Some(text);
    }

    fn device_event(&mut self, event: DeviceEvent) {
        match event {
            DeviceEvent::Searching => {
                self.connected = false;
                self.port = None;
            }
            DeviceEvent::Connected { port } => {
                self.connected = true;
                self.port = Some(port);
                self.layout_time = None;
                self.display_drawn = false;
            }
            DeviceEvent::Disconnected { reason } => {
                self.connected = false;
                self.error(format!("controller disconnected: {reason}"));
            }
            DeviceEvent::BadFrame(_) => {}
            DeviceEvent::Message(message) => match message {
                DeviceMsg::Version(v) => self.firmware = Some(v.version),
                DeviceMsg::Layout(root) => {
                    let layout = Layout::from_root(&root);
                    let ids: Vec<u8> = layout.modules.iter().map(|m| m.local_id).collect();
                    let events = self.engine.set_layout(layout);
                    self.dispatch(events);
                    for id in ids {
                        self.device.send(HostMsg::GetState(id));
                    }
                    self.schedule_display(DISPLAY_SETTLE_LAYOUT);
                }
                DeviceMsg::LayoutTime(time) => {
                    if self.layout_time.is_some_and(|known| known != time) {
                        self.device.send(HostMsg::GetLayout);
                    }
                    self.layout_time = Some(time);
                }
                DeviceMsg::Input { events, noop } => {
                    for e in &events {
                        let checked = self.engine.layout().module(e.id).is_some_and(|m| m.kind.verified());
                        if !checked {
                            let hex: Vec<String> = e.v.iter().map(|b| format!("{b:02x}")).collect();
                            self.raw.insert(e.id, hex.join(" "));
                        }
                        let out = self.engine.handle_input(e, noop);
                        self.dispatch(out);
                    }
                }
                DeviceMsg::Error(code) => self.error(format!("Core error {code}")),
                DeviceMsg::Other { .. } => {}
            },
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Apply { file, profile } => {
                let switched = file != self.file;
                self.file = file;
                let events = self.engine.set_profile(on_computer(profile));
                self.dispatch(events);
                if self.engine.route() != Route::Computer {
                    self.sink = None;
                }
                if switched {
                    self.sink_tried = None;
                }
                self.schedule_display(DISPLAY_SETTLE);
            }
            Command::Settings(settings) => {
                let port_changed = settings.midi_port != self.settings.midi_port;
                let display_changed = (&settings.display, settings.display_rotate)
                    != (&self.settings.display, self.settings.display_rotate);
                self.settings = settings;
                if port_changed {
                    self.sink = None;
                    self.sink_tried = None;
                }
                // Only a change to the display redraws it: a redraw blanks the screen first.
                if display_changed {
                    self.display_drawn = false;
                    self.schedule_display(Duration::ZERO);
                }
            }
            Command::ProfilesChanged => self.refresh_app_profiles(),
            Command::Redraw => {
                self.display_drawn = false;
                self.schedule_display(Duration::ZERO);
            }
            Command::Power(on) if on == self.off => {
                if on {
                    self.device =
                        if self.demo { Link::Demo(Demo::new()) } else { Link::Device(Device::spawn(None)) };
                } else {
                    // The Core keeps its own actions after the port closes:
                    // take them away first, so that off means silent.
                    let ids: Vec<u32> =
                        self.engine.layout().modules.iter().map(|m| m.local_id as u32).collect();
                    for id in ids {
                        self.device.send(HostMsg::ClearAction(id));
                    }
                    std::thread::sleep(Duration::from_millis(250));
                    self.device = Link::Off;
                    let events = self.engine.set_layout(Default::default());
                    drop(events);
                    self.connected = false;
                    self.port = None;
                    self.raw.clear();
                }
                self.off = !on;
            }
            Command::Power(_) => {}
        }
    }

    fn dispatch(&mut self, events: Vec<EngineEvent>) {
        for event in events {
            match event {
                EngineEvent::Midi(bytes) => {
                    if let Some(sink) = &mut self.sink {
                        if let Err(e) = sink.send(&bytes) {
                            self.last_error = Some(format!("{e:#}"));
                            self.sink = None;
                        }
                    }
                    self.recent.push_back(Recent {
                        at: self.started.elapsed().as_millis() as u64,
                        text: describe_midi(&bytes),
                    });
                    while self.recent.len() > RECENT {
                        self.recent.pop_front();
                    }
                }
                EngineEvent::Device(message) => self.device.send(message),
                EngineEvent::SwitchProfile(target) => self.switch_profile(target),
            }
        }
    }

    /// Brings up the profile a button asked for and remembers it.
    fn switch_profile(&mut self, target: ProfileTarget) {
        let list = self.store.list();
        let here = list.iter().position(|e| e.file == self.file);
        let file = match target {
            ProfileTarget::File(file) => file,
            _ if list.len() < 2 => return,
            ProfileTarget::Next => list[here.map_or(0, |i| (i + 1) % list.len())].file.clone(),
            ProfileTarget::Previous => {
                list[here.map_or(0, |i| (i + list.len() - 1) % list.len())].file.clone()
            }
        };
        if file == self.file {
            return;
        }
        match self.store.load(&file) {
            Ok(profile) => {
                if let Err(e) = self.store.update_settings(|s| s.active = Some(file.clone())) {
                    self.error(format!("{e:#}"));
                }
                self.command(Command::Apply { file, profile });
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn midi_port(&self) -> String {
        self.settings.midi_port_name()
    }

    /// Opens the MIDI port when the computer route needs it, retrying now and then.
    fn ensure_midi(&mut self) {
        if self.engine.route() != Route::Computer || self.sink.is_some() {
            return;
        }
        if self.sink_tried.is_some_and(|t| t.elapsed() < MIDI_RETRY) {
            return;
        }
        self.sink_tried = Some(Instant::now());
        match midi::open_output(&self.midi_port()) {
            Ok(sink) => self.sink = Some(sink),
            Err(e) => self.last_error = Some(format!("{e:#}")),
        }
    }

    fn refresh_app_profiles(&mut self) {
        self.app_profiles =
            self.store.list().into_iter().filter(|e| !e.apps.is_empty()).map(|e| (e.file, e.apps)).collect();
    }

    fn follow_focus(&mut self) {
        if !self.settings.follow_apps || self.focus_checked.elapsed() < FOCUS_POLL {
            if !self.settings.follow_apps {
                self.foreground = None;
            }
            return;
        }
        self.focus_checked = Instant::now();
        let Some(program) = focus::foreground_program() else {
            return;
        };
        if self.foreground.as_deref() == Some(program.as_str()) {
            return;
        }
        self.foreground = Some(program.clone());
        // Reprise's own window and the browser hosting it never switch.
        if focus::is_own_window(&program) {
            return;
        }
        let Some(file) = focus::pick(&self.app_profiles, &program) else {
            return;
        };
        if file == self.file {
            return;
        }
        match self.store.load(&file) {
            Ok(profile) => self.command(Command::Apply { file, profile }),
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn schedule_display(&mut self, after: Duration) {
        self.display_due = Some(Instant::now() + after);
    }

    fn maybe_draw(&mut self) {
        let Some(due) = self.display_due else { return };
        if Instant::now() < due || !self.connected {
            return;
        }
        self.display_due = None;
        let screen = if self.settings.display.as_deref() == Some("off") {
            Screen::blank()
        } else {
            Screen::for_profile(self.engine.profile())
        };
        let image = display::render(&screen, self.settings.display_rotate);
        self.device.send_batch(display::messages(&image, !self.display_drawn));
        self.display_drawn = true;
    }

    fn publish(&mut self) {
        let engine = &self.engine;
        let modules = engine
            .layout()
            .modules
            .iter()
            .map(|m| ModuleInfo {
                id: m.local_id,
                kind: m.kind.key(),
                index: m.index,
                depth: m.depth,
                parent: m.parent,
                verified: m.kind.verified(),
                controls: m.kind.control_names(),
            })
            .collect();
        let controls = engine
            .snapshot()
            .into_iter()
            .map(|c| ControlInfo {
                module: c.module_id,
                control: c.control,
                position: c.position,
                pressed: c.pressed,
                values: c.values,
            })
            .collect();
        let route = match engine.route() {
            Route::Computer => "computer",
            _ => "core",
        };
        let next = Live {
            connection: if self.off {
                "off"
            } else if self.connected {
                "connected"
            } else {
                "searching"
            }
            .into(),
            port: self.port.clone(),
            firmware: self.firmware.clone(),
            modules,
            controls,
            route: route.into(),
            active: self.file.clone(),
            profile_name: engine.profile().name.clone(),
            unbound: engine.unbound(),
            midi_port: self.sink.as_ref().map(|s| s.describe()),
            midi_error: if route == "computer" && self.sink.is_none() {
                Some(format!("MIDI port \"{}\" is not open", self.midi_port()))
            } else {
                None
            },
            midi_caution: self.sink.as_ref().and_then(|s| s.caution()),
            recent: self.recent.clone(),
            raw: self.raw.clone(),
            foreground: self.foreground.clone(),
            last_error: self.last_error.clone(),
            revision: 0,
        };
        if let Ok(mut live) = self.live.lock() {
            let next = Live { revision: live.revision, ..next };
            if next != *live {
                self.revision += 1;
                *live = Live { revision: self.revision, ..next };
            }
        }
    }
}

/// The app always sends the MIDI itself, on the Reprise port: one port for
/// a music program to listen to, whatever the profile file says.
fn on_computer(mut profile: Profile) -> Profile {
    profile.route = Route::Computer;
    profile
}
