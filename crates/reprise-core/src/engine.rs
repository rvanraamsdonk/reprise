//! The engine: control input in, MIDI out.
//!
//! The engine holds no I/O. It is fed the Core's input reports and returns
//! the MIDI messages and Core commands that follow from them, so every rule
//! can be tested without hardware.

use std::collections::HashMap;

use crate::firmware;
use crate::layout::{read_controls, ControlValue, Layout};
use crate::profile::{module_kind, parse_color, ButtonAction, ButtonMode, Output, Profile, Route};
use crate::protocol::{HostMsg, InputEvent, LED_COMMIT, LED_KEY_MODULE, LED_KEY_SUBMODULE};
use crate::shaping::JitterFilter;

/// Something the engine wants done.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// One complete MIDI message to send.
    Midi(Vec<u8>),
    /// A command for the Core (LED colours).
    Device(HostMsg),
    /// The active layer changed; `None` is the base profile.
    LayerChanged(Option<String>),
}

/// One control's live state.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlSnapshot {
    pub module_id: u8,
    pub control: &'static str,
    /// Normalised position (0.0 to 1.0), once the control has reported.
    pub position: Option<f32>,
    pub pressed: bool,
    /// What each of the control's active outputs sends at this position.
    pub values: Vec<u16>,
}

#[derive(Default)]
struct ControlState {
    filter: JitterFilter,
    /// Normalised position, once known.
    position: Option<f32>,
    pressed: bool,
    toggled: bool,
}

#[derive(Default)]
struct OutputState {
    /// The value last sent.
    last: Option<u16>,
    /// Waiting for the fader to pass `last` before sending again.
    waiting: bool,
    /// Where the fader was, in output units, when last looked at while waiting.
    approach: Option<u16>,
}

type ControlKey = (u8, &'static str);
type OutputKey = (u8, &'static str, String, usize);

pub struct Engine {
    profile: Profile,
    /// `Core` or `Computer`, resolved from the profile.
    route: Route,
    layout: Layout,
    /// Local module id to index into `profile.modules`.
    bound: HashMap<u8, usize>,
    layer: Option<String>,
    controls: HashMap<ControlKey, ControlState>,
    outputs: HashMap<OutputKey, OutputState>,
}

/// Default share of the range one dial tick covers.
const DEFAULT_TICK_SIZE: f32 = 1.0 / 128.0;

fn shaped(x: f32, curve: &crate::shaping::Curve, invert: bool) -> f32 {
    let y = curve.apply(x);
    if invert {
        1.0 - y
    } else {
        y
    }
}

/// The value an output sends for a normalised position.
pub fn output_value(output: &Output, x: f32) -> u16 {
    match output {
        Output::Cc { min, max, curve, invert, bits, .. } => {
            let v = min + shaped(x, curve, *invert) * (max - min);
            if *bits == 14 {
                (v / 127.0 * 16383.0).round().clamp(0.0, 16383.0) as u16
            } else {
                v.round().clamp(0.0, 127.0) as u16
            }
        }
        Output::ChannelPressure { min, max, curve, invert, .. } => {
            (min + shaped(x, curve, *invert) * (max - min)).round().clamp(0.0, 127.0) as u16
        }
        Output::PitchBend { min, max, curve, invert, .. } => {
            let bend = min + shaped(x, curve, *invert) * (max - min);
            let scale = if bend >= 0.0 { 8191.0 } else { 8192.0 };
            (8192.0 + bend * scale).round().clamp(0.0, 16383.0) as u16
        }
    }
}

/// How close a fader must be to the last sent value to take over at once.
fn pickup_tolerance(output: &Output) -> u16 {
    match output {
        Output::Cc { bits: 14, .. } | Output::PitchBend { .. } => 2 * 129,
        _ => 2,
    }
}

fn status(kind: u8, channel: Option<u8>, default_channel: u8) -> u8 {
    kind | (channel.unwrap_or(default_channel).clamp(1, 16) - 1)
}

fn output_midi(
    output: &Output,
    value: u16,
    previous: Option<u16>,
    default_channel: u8,
    out: &mut Vec<EngineEvent>,
) {
    match output {
        Output::Cc { cc, channel, bits, .. } => {
            let st = status(0xB0, *channel, default_channel);
            if *bits == 14 {
                let (msb, lsb) = ((value >> 7) as u8, (value & 0x7F) as u8);
                if previous.map(|p| (p >> 7) as u8) != Some(msb) {
                    out.push(EngineEvent::Midi(vec![st, *cc, msb]));
                }
                out.push(EngineEvent::Midi(vec![st, cc + 32, lsb]));
            } else {
                out.push(EngineEvent::Midi(vec![st, *cc, value as u8]));
            }
        }
        Output::ChannelPressure { channel, .. } => {
            out.push(EngineEvent::Midi(vec![status(0xD0, *channel, default_channel), value as u8]));
        }
        Output::PitchBend { channel, .. } => {
            out.push(EngineEvent::Midi(vec![
                status(0xE0, *channel, default_channel),
                (value & 0x7F) as u8,
                (value >> 7) as u8,
            ]));
        }
    }
}

impl Engine {
    pub fn new(profile: Profile) -> Self {
        Engine {
            route: profile.resolved_route(),
            profile,
            layout: Layout::default(),
            bound: HashMap::new(),
            layer: None,
            controls: HashMap::new(),
            outputs: HashMap::new(),
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn layer(&self) -> Option<&str> {
        self.layer.as_deref()
    }

    /// Where the MIDI is produced: `Route::Core` or `Route::Computer`.
    pub fn route(&self) -> Route {
        self.route
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Where every bound control stands right now, for a user interface.
    pub fn snapshot(&self) -> Vec<ControlSnapshot> {
        let mut ids: Vec<(&u8, &usize)> = self.bound.iter().collect();
        ids.sort();
        let mut out = Vec::new();
        for (&id, &module_index) in ids {
            let module = &self.profile.modules[module_index];
            for name in module_kind(&module.kind).control_names().iter().copied() {
                let state = self.controls.get(&(id, name));
                let position = state.and_then(|s| s.position);
                let values = match (module.controls.get(name), position) {
                    (Some(binding), Some(x)) => binding
                        .active(self.layer.as_deref())
                        .outputs
                        .iter()
                        .map(|output| output_value(output, x))
                        .collect(),
                    _ => Vec::new(),
                };
                out.push(ControlSnapshot {
                    module_id: id,
                    control: name,
                    position,
                    pressed: state.is_some_and(|s| s.pressed),
                    values,
                });
            }
        }
        out
    }

    /// Profile entries that match no attached module.
    pub fn unbound(&self) -> Vec<String> {
        self.profile
            .modules
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.bound.values().any(|b| b == i))
            .map(|(_, m)| format!("{} {}", m.kind, m.index))
            .collect()
    }

    /// Takes a new module layout. Returns the LED commands for it.
    pub fn set_layout(&mut self, layout: Layout) -> Vec<EngineEvent> {
        self.layout = layout;
        self.bind();
        let ids: Vec<u8> = self.layout.modules.iter().map(|m| m.local_id).collect();
        self.controls.retain(|(id, _), _| ids.contains(id));
        self.outputs.retain(|(id, ..), _| ids.contains(id));
        let mut out = Vec::new();
        self.push_actions(&mut out);
        self.push_colors(&mut out);
        out
    }

    /// Replaces the profile and forgets all sent values.
    pub fn set_profile(&mut self, profile: Profile) -> Vec<EngineEvent> {
        self.route = profile.resolved_route();
        // An edit to the profile should not throw the user out of the layer
        // they are working in.
        if !self.layer.as_ref().is_some_and(|l| profile.layer_names().contains(l)) {
            self.layer = None;
        }
        self.profile = profile;
        self.outputs.clear();
        for state in self.controls.values_mut() {
            state.toggled = false;
        }
        self.bind();
        let mut out = vec![EngineEvent::LayerChanged(self.layer.clone())];
        self.push_actions(&mut out);
        self.push_colors(&mut out);
        out
    }

    /// Commands that make the Core's own actions match the profile: all of
    /// them cleared, then, on the Core route, the active ones programmed.
    fn push_actions(&self, out: &mut Vec<EngineEvent>) {
        for module in &self.layout.modules {
            out.push(EngineEvent::Device(HostMsg::ClearAction(module.local_id as u32)));
        }
        if self.route != Route::Core {
            return;
        }
        let mut ids: Vec<(&u8, &usize)> = self.bound.iter().collect();
        ids.sort();
        for (&id, &module_index) in ids {
            let module = &self.profile.modules[module_index];
            let kind = module_kind(&module.kind);
            for name in kind.control_names().iter().copied() {
                let Some(binding) = module.controls.get(name) else {
                    continue;
                };
                let active = binding.active(self.layer.as_deref());
                let channel = self.profile.midi_channel;
                let outputs = active.outputs.iter().filter_map(|output| {
                    firmware::output_config(kind, name, output, binding.input.as_ref(), channel).ok()
                });
                let action = active
                    .action
                    .and_then(|a| firmware::action_config(kind, name, a, channel).ok().flatten());
                for config in outputs.chain(action) {
                    out.push(EngineEvent::Device(HostMsg::AddAction { id: id as u32, config }));
                }
            }
        }
    }

    fn bind(&mut self) {
        self.bound.clear();
        for (i, binding) in self.profile.modules.iter().enumerate() {
            if let Some(module) = self.layout.find(module_kind(&binding.kind), binding.index) {
                self.bound.insert(module.local_id, i);
            }
        }
    }

    /// Handles one module's input report.
    pub fn handle_input(&mut self, event: &InputEvent, noop: bool) -> Vec<EngineEvent> {
        let mut out = Vec::new();
        let Some(kind) = self.layout.module(event.id).map(|m| m.kind) else {
            return out;
        };
        let Some(&module_index) = self.bound.get(&event.id) else {
            return out;
        };
        let mut next_layer: Option<Option<String>> = None;

        {
            let Engine { profile, controls, outputs, layer, route, .. } = self;
            // On the Core route the firmware sends the MIDI; the computer
            // only follows positions and handles layer buttons.
            let computer = *route == Route::Computer;
            let module = &profile.modules[module_index];
            for (name, value) in read_controls(kind, &event.v) {
                let Some(binding) = module.controls.get(name) else {
                    continue;
                };
                let state = controls.entry((event.id, name)).or_default();
                let active = binding.active(layer.as_deref());

                let moved_to = match value {
                    ControlValue::Position(raw) => {
                        let cond = binding.input.unwrap_or_default();
                        if noop || state.filter.last().is_none() {
                            // A status report, or the first reading: take it
                            // as the resting position without sending.
                            state.filter.prime(raw);
                            state.position = Some(cond.normalise(raw));
                            None
                        } else {
                            state.filter.accept(raw, cond.jitter).map(|raw| cond.normalise(raw))
                        }
                    }
                    ControlValue::Ticks(ticks) => {
                        if noop || ticks == 0 {
                            None
                        } else {
                            let step = binding.tick_size.unwrap_or(DEFAULT_TICK_SIZE);
                            let from = state.position.unwrap_or(0.0);
                            Some((from + ticks as f32 * step).clamp(0.0, 1.0))
                        }
                    }
                    ControlValue::Pressed(pressed) => {
                        let was = std::mem::replace(&mut state.pressed, pressed);
                        if !noop && was != pressed {
                            let layer_action = matches!(
                                active.action,
                                Some(ButtonAction::ToggleLayer { .. } | ButtonAction::HoldLayer { .. })
                            );
                            if let Some(action) = active.action.filter(|_| computer || layer_action) {
                                button_action(
                                    action,
                                    pressed,
                                    state,
                                    layer.as_deref(),
                                    profile.midi_channel,
                                    &mut next_layer,
                                    &mut out,
                                );
                            }
                        }
                        None
                    }
                };

                let Some(x) = moved_to else { continue };
                state.position = Some(x);
                if !computer {
                    continue;
                }
                for (i, output) in active.outputs.iter().enumerate() {
                    let value = output_value(output, x);
                    let st = outputs.entry((event.id, name, active.layer.to_owned(), i)).or_default();
                    if st.waiting {
                        let target = st.last.unwrap_or(value);
                        let reached = match st.approach {
                            Some(prev) => {
                                (prev <= target && value >= target) || (prev >= target && value <= target)
                            }
                            None => value == target,
                        };
                        st.approach = Some(value);
                        if !reached {
                            continue;
                        }
                        st.waiting = false;
                    }
                    if st.last != Some(value) {
                        output_midi(output, value, st.last, profile.midi_channel, &mut out);
                        st.last = Some(value);
                    }
                }
            }
        }

        if let Some(layer) = next_layer {
            self.set_layer(layer, &mut out);
        }
        out
    }

    /// Switches the active layer and arms pickup for the controls it changes.
    pub fn set_layer(&mut self, new: Option<String>, out: &mut Vec<EngineEvent>) {
        if self.layer == new {
            return;
        }
        let old = std::mem::replace(&mut self.layer, new.clone());
        for (&id, &module_index) in &self.bound {
            let module = &self.profile.modules[module_index];
            for name in module_kind(&module.kind).control_names().iter().copied() {
                let Some(binding) = module.controls.get(name) else {
                    continue;
                };
                let after = binding.active(new.as_deref());
                if binding.active(old.as_deref()).layer == after.layer {
                    continue;
                }
                let position = self.controls.get(&(id, name)).and_then(|c| c.position);
                for (i, output) in after.outputs.iter().enumerate() {
                    let st = self.outputs.entry((id, name, after.layer.to_owned(), i)).or_default();
                    let now = position.map(|x| output_value(output, x));
                    st.approach = now;
                    st.waiting = match (self.profile.pickup, st.last, now) {
                        (true, Some(target), Some(now)) => now.abs_diff(target) > pickup_tolerance(output),
                        (true, Some(_), None) => true,
                        _ => false,
                    };
                }
            }
        }
        out.push(EngineEvent::LayerChanged(new));
        if self.route == Route::Core {
            self.push_actions(out);
        }
        self.push_colors(out);
    }

    /// LED commands for every bound module, for the active layer.
    fn push_colors(&self, out: &mut Vec<EngineEvent>) {
        let mut ids: Vec<(&u8, &usize)> = self.bound.iter().collect();
        ids.sort();
        for (&id, &module_index) in ids {
            let module = &self.profile.modules[module_index];
            let kind = module_kind(&module.kind);
            let names = kind.control_names();
            let color_of = |name: &str| -> Option<u32> {
                module
                    .controls
                    .get(name)
                    .and_then(|c| c.active(self.layer.as_deref()).color)
                    .or(module.color.as_deref())
                    .and_then(|text| parse_color(text).ok())
            };
            if kind.has_sub_leds() {
                let colors: Vec<Option<u32>> = names.iter().take(3).map(|n| color_of(n)).collect();
                if colors.iter().all(Option::is_none) {
                    continue;
                }
                for (i, color) in colors.iter().enumerate() {
                    if let Some(rgb) = color {
                        out.push(EngineEvent::Device(HostMsg::SetModule {
                            id,
                            key: LED_KEY_SUBMODULE,
                            value: rgb | (i as u32) << 24,
                        }));
                    }
                }
                out.push(EngineEvent::Device(HostMsg::SetModule {
                    id,
                    key: LED_KEY_SUBMODULE,
                    value: LED_COMMIT,
                }));
            } else if let Some(rgb) = names
                .first()
                .and_then(|n| color_of(n))
                .or_else(|| module.color.as_deref().and_then(|text| parse_color(text).ok()))
            {
                out.push(EngineEvent::Device(HostMsg::SetModule { id, key: LED_KEY_MODULE, value: rgb }));
            }
        }
    }
}

fn button_action(
    action: &ButtonAction,
    pressed: bool,
    state: &mut ControlState,
    layer: Option<&str>,
    default_channel: u8,
    next_layer: &mut Option<Option<String>>,
    out: &mut Vec<EngineEvent>,
) {
    match action {
        ButtonAction::ToggleLayer { layer: target } => {
            if pressed {
                *next_layer = Some(if layer == Some(target.as_str()) { None } else { Some(target.clone()) });
            }
        }
        ButtonAction::HoldLayer { layer: target } => {
            if pressed {
                *next_layer = Some(Some(target.clone()));
            } else if layer == Some(target.as_str()) {
                *next_layer = Some(None);
            }
        }
        ButtonAction::Cc { cc, channel, on, off, mode } => {
            let value = match mode {
                ButtonMode::Momentary => Some(if pressed { *on } else { *off }),
                ButtonMode::Toggle if pressed => {
                    state.toggled = !state.toggled;
                    Some(if state.toggled { *on } else { *off })
                }
                ButtonMode::Toggle => None,
            };
            if let Some(value) = value {
                out.push(EngineEvent::Midi(vec![status(0xB0, *channel, default_channel), *cc, value]));
            }
        }
        ButtonAction::Note { note, channel, velocity } => {
            let message = if pressed {
                vec![status(0x90, *channel, default_channel), *note, *velocity]
            } else {
                vec![status(0x80, *channel, default_channel), *note, 0]
            };
            out.push(EngineEvent::Midi(message));
        }
        ButtonAction::ProgramChange { program, channel } => {
            if pressed {
                out.push(EngineEvent::Midi(vec![status(0xC0, *channel, default_channel), *program]));
            }
        }
    }
}

/// A short human-readable form of a MIDI message, for logs.
pub fn describe_midi(bytes: &[u8]) -> String {
    let Some(&st) = bytes.first() else {
        return String::new();
    };
    let ch = (st & 0x0F) + 1;
    let d1 = bytes.get(1).copied().unwrap_or(0);
    let d2 = bytes.get(2).copied().unwrap_or(0);
    match st & 0xF0 {
        0x80 => format!("ch {ch}  note off {d1}"),
        0x90 => format!("ch {ch}  note on {d1} velocity {d2}"),
        0xB0 => format!("ch {ch}  CC {d1} = {d2}"),
        0xC0 => format!("ch {ch}  program {d1}"),
        0xD0 => format!("ch {ch}  pressure {d1}"),
        0xE0 => format!("ch {ch}  pitch bend {}", (d1 as i32 | (d2 as i32) << 7) - 8192),
        _ => format!("{bytes:02X?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Node;

    fn layout() -> Layout {
        let slider = Node { local_id: 1, type_id: 10, uuid: vec![], children: vec![] };
        let root = Node { local_id: 0, type_id: 25, uuid: vec![], children: vec![Some(slider)] };
        Layout::from_root(&root)
    }

    /// An engine that shapes on the computer, whatever the profile allows.
    fn computer(mut profile: Profile) -> Engine {
        profile.route = Route::Computer;
        let mut e = Engine::new(profile);
        e.set_layout(layout());
        e
    }

    fn engine(profile: &str) -> Engine {
        computer(Profile::from_json(profile).unwrap())
    }

    fn faders(a: u8, b: u8, c: u8) -> InputEvent {
        InputEvent { id: 1, v: vec![0, a, b, c, 0, 0, 0, 0] }
    }

    fn core(mask: u8) -> InputEvent {
        InputEvent { id: 0, v: vec![mask, 0, 0, 0, 0, 0, 0, 0] }
    }

    fn midi(events: &[EngineEvent]) -> Vec<Vec<u8>> {
        events
            .iter()
            .filter_map(|e| match e {
                EngineEvent::Midi(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .collect()
    }

    const ONE_CC: &str = r#"{"name":"t","modules":[{"type":"slider3x","controls":{
        "slider1":{"outputs":[{"type":"cc","cc":1}]}}}]}"#;

    #[test]
    fn first_reading_is_a_baseline_and_sends_nothing() {
        let mut e = engine(ONE_CC);
        assert!(midi(&e.handle_input(&faders(30, 0, 0), false)).is_empty());
        assert!(midi(&e.handle_input(&faders(30, 0, 0), true)).is_empty());
    }

    #[test]
    fn moving_a_fader_sends_its_controller() {
        let mut e = engine(ONE_CC);
        e.handle_input(&faders(0, 0, 0), true);
        assert_eq!(midi(&e.handle_input(&faders(128, 0, 0), false)), vec![vec![0xB0, 1, 64]]);
        assert_eq!(midi(&e.handle_input(&faders(255, 0, 0), false)), vec![vec![0xB0, 1, 127]]);
        assert_eq!(midi(&e.handle_input(&faders(0, 0, 0), false)), vec![vec![0xB0, 1, 0]]);
    }

    #[test]
    fn resting_flicker_sends_nothing() {
        let mut e = engine(ONE_CC);
        e.handle_input(&faders(0, 0, 0), true);
        for raw in [1, 0, 1, 0] {
            assert!(midi(&e.handle_input(&faders(raw, 0, 0), false)).is_empty());
        }
    }

    #[test]
    fn unchanged_value_is_not_repeated() {
        let mut e = engine(ONE_CC);
        e.handle_input(&faders(100, 0, 0), true);
        // 102 and 103 both round to CC 51.
        assert_eq!(midi(&e.handle_input(&faders(102, 0, 0), false)).len(), 1);
        assert!(midi(&e.handle_input(&faders(103, 0, 0), false)).is_empty());
    }

    #[test]
    fn one_fader_can_drive_two_controllers_with_their_own_ranges() {
        let mut e = engine(
            r#"{"name":"t","midi_channel":3,"modules":[{"type":"slider3x","controls":{
            "slider2":{"outputs":[
                {"type":"cc","cc":1},
                {"type":"cc","cc":11,"min":40,"max":100,"channel":5}]}}}]}"#,
        );
        e.handle_input(&faders(0, 0, 0), true);
        assert_eq!(
            midi(&e.handle_input(&faders(0, 255, 0), false)),
            vec![vec![0xB2, 1, 127], vec![0xB4, 11, 100]]
        );
        assert_eq!(
            midi(&e.handle_input(&faders(0, 0, 0), false)),
            vec![vec![0xB2, 1, 0], vec![0xB4, 11, 40]]
        );
    }

    #[test]
    fn invert_and_gamma_shape_the_value() {
        let mut e = engine(
            r#"{"name":"t","modules":[{"type":"slider3x","controls":{
            "slider1":{"outputs":[
                {"type":"cc","cc":1,"invert":true},
                {"type":"cc","cc":2,"curve":{"gamma":2.0}}]}}}]}"#,
        );
        e.handle_input(&faders(0, 0, 0), true);
        // Raw 128 normalises to about 0.502.
        assert_eq!(
            midi(&e.handle_input(&faders(128, 0, 0), false)),
            vec![vec![0xB0, 1, 63], vec![0xB0, 2, 32]]
        );
    }

    #[test]
    fn fourteen_bit_sends_coarse_then_fine() {
        let mut e = engine(
            r#"{"name":"t","modules":[{"type":"slider3x","controls":{
            "slider1":{"outputs":[{"type":"cc","cc":1,"bits":14}]}}}]}"#,
        );
        e.handle_input(&faders(0, 0, 0), true);
        assert_eq!(
            midi(&e.handle_input(&faders(255, 0, 0), false)),
            vec![vec![0xB0, 1, 127], vec![0xB0, 33, 127]]
        );
    }

    #[test]
    fn builtin_profile_swaps_fader_three_with_core_button_one() {
        let mut e = computer(Profile::builtin());
        e.handle_input(&faders(0, 0, 0), true);
        e.handle_input(&core(0), true);

        assert_eq!(midi(&e.handle_input(&faders(0, 0, 200), false)), vec![vec![0xB0, 21, 100]]);

        let events = e.handle_input(&core(1), false);
        assert!(events.contains(&EngineEvent::LayerChanged(Some("volume".into()))));
        e.handle_input(&core(0), false);
        assert_eq!(e.layer(), Some("volume"));

        // Volume was never sent, so the fader takes over at once.
        assert_eq!(midi(&e.handle_input(&faders(0, 0, 100), false)), vec![vec![0xB0, 7, 50]]);
        // The other faders are untouched by the layer.
        assert_eq!(midi(&e.handle_input(&faders(128, 0, 100), false)), vec![vec![0xB0, 1, 64]]);

        e.handle_input(&core(1), false);
        e.handle_input(&core(0), false);
        assert_eq!(e.layer(), None);

        // Vibrato was left at 100; the fader now sits at 50 and must reach
        // 100 before it sends again.
        assert!(midi(&e.handle_input(&faders(128, 0, 150), false)).is_empty());
        assert_eq!(midi(&e.handle_input(&faders(128, 0, 204), false)), vec![vec![0xB0, 21, 102]]);
        assert_eq!(midi(&e.handle_input(&faders(128, 0, 180), false)), vec![vec![0xB0, 21, 90]]);
    }

    #[test]
    fn pickup_can_be_switched_off() {
        let mut profile = Profile::builtin();
        profile.pickup = false;
        let mut e = computer(profile);
        e.handle_input(&faders(0, 0, 0), true);
        e.handle_input(&faders(0, 0, 200), false);
        e.handle_input(&core(1), false);
        e.handle_input(&faders(0, 0, 100), false);
        e.handle_input(&core(0), false);
        e.handle_input(&core(1), false);
        assert_eq!(midi(&e.handle_input(&faders(0, 0, 150), false)), vec![vec![0xB0, 21, 75]]);
    }

    #[test]
    fn buttons_send_notes_and_controllers() {
        let mut e = engine(
            r#"{"name":"t","modules":[{"type":"core","controls":{
            "button1":{"action":{"type":"note","note":60}},
            "button2":{"action":{"type":"cc","cc":64,"mode":"toggle"}}}}]}"#,
        );
        e.handle_input(&core(0), true);
        assert_eq!(midi(&e.handle_input(&core(1), false)), vec![vec![0x90, 60, 100]]);
        assert_eq!(midi(&e.handle_input(&core(0), false)), vec![vec![0x80, 60, 0]]);
        assert_eq!(midi(&e.handle_input(&core(2), false)), vec![vec![0xB0, 64, 127]]);
        assert!(midi(&e.handle_input(&core(0), false)).is_empty());
        assert_eq!(midi(&e.handle_input(&core(2), false)), vec![vec![0xB0, 64, 0]]);
    }

    #[test]
    fn layout_brings_led_colours_and_layers_change_them() {
        let mut e = Engine::new(Profile::builtin());
        let events = e.set_layout(layout());
        let leds: Vec<&HostMsg> = events
            .iter()
            .filter_map(|ev| match ev {
                EngineEvent::Device(m @ HostMsg::SetModule { .. }) => Some(m),
                _ => None,
            })
            .collect();
        // Three sub-LEDs and a commit.
        assert_eq!(leds.len(), 4);
        assert_eq!(leds[0], &HostMsg::SetModule { id: 1, key: LED_KEY_SUBMODULE, value: 0xFF | 0x6A << 8 });
        assert_eq!(leds[3], &HostMsg::SetModule { id: 1, key: LED_KEY_SUBMODULE, value: LED_COMMIT });

        let events = e.handle_input(&core(1), false);
        assert!(events.contains(&EngineEvent::Device(HostMsg::SetModule {
            id: 1,
            key: LED_KEY_SUBMODULE,
            value: 0xFF_FFFF | 2 << 24
        })));
    }

    fn actions(events: &[EngineEvent]) -> Vec<HostMsg> {
        events
            .iter()
            .filter_map(|ev| match ev {
                EngineEvent::Device(m @ (HostMsg::AddAction { .. } | HostMsg::ClearAction(_))) => {
                    Some(m.clone())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn core_route_programs_the_core_and_sends_no_midi_itself() {
        let mut e = Engine::new(Profile::builtin());
        assert_eq!(e.route(), Route::Core);
        let events = e.set_layout(layout());
        assert_eq!(
            actions(&events),
            vec![
                HostMsg::ClearAction(0),
                HostMsg::ClearAction(1),
                HostMsg::AddAction { id: 1, config: [1, 1, 0, 4, 1, 0, 0, 0, 0, 0] },
                HostMsg::AddAction { id: 1, config: [1, 2, 0, 4, 11, 0, 0, 0, 0, 0] },
                HostMsg::AddAction { id: 1, config: [1, 3, 0, 4, 21, 0, 0, 0, 0, 0] },
            ]
        );

        e.handle_input(&faders(0, 0, 0), true);
        assert!(midi(&e.handle_input(&faders(200, 0, 0), false)).is_empty());

        // The layer button reprograms fader 3 from vibrato to volume.
        let events = e.handle_input(&core(1), false);
        assert_eq!(e.layer(), Some("volume"));
        assert!(
            actions(&events).contains(&HostMsg::AddAction { id: 1, config: [1, 3, 0, 4, 7, 0, 0, 0, 0, 0] })
        );
        assert!(!actions(&events)
            .contains(&HostMsg::AddAction { id: 1, config: [1, 3, 0, 4, 21, 0, 0, 0, 0, 0] }));
    }

    #[test]
    fn computer_route_clears_leftover_core_actions() {
        let mut profile = Profile::builtin();
        profile.route = Route::Computer;
        let mut e = Engine::new(profile);
        let events = e.set_layout(layout());
        assert_eq!(actions(&events), vec![HostMsg::ClearAction(0), HostMsg::ClearAction(1)]);
    }

    #[test]
    fn profile_entries_without_a_module_are_reported() {
        let e = engine(r#"{"name":"t","modules":[{"type":"dial3x","controls":{}}]}"#);
        assert_eq!(e.unbound(), vec!["dial3x 0".to_owned()]);
    }

    #[test]
    fn input_for_unknown_modules_is_ignored() {
        let mut e = engine(ONE_CC);
        assert!(e.handle_input(&InputEvent { id: 9, v: vec![1, 2, 3] }, false).is_empty());
    }
}
