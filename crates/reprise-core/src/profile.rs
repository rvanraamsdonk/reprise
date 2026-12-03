//! Profiles: which control sends what.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::shaping::{Curve, InputConditioning};

/// The built-in starter profile: three faders for expression in Cubase.
pub const DEFAULT_PROFILE_JSON: &str = include_str!("../../../profiles/cubase.json");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    /// MIDI channel (1 to 16) for outputs that do not name one.
    #[serde(default = "default_channel")]
    pub midi_channel: u8,
    /// Read from older files and dropped.
    #[serde(default, skip_serializing, rename = "pickup")]
    old_pickup: Legacy,
    /// The picture shown on the Core's display with the profile's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
    /// Where the MIDI is produced.
    #[serde(default)]
    pub route: Route,
    #[serde(default)]
    pub modules: Vec<ModuleBinding>,
    /// Program file names (such as "Cubase14.exe") that bring this profile
    /// up when they come to the front.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<String>,
}

/// Where a profile's MIDI is produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// The Core when it can do everything the profile asks, else the computer.
    #[default]
    Auto,
    /// The Core sends on its own "Monogram MIDI" port. No shaping.
    Core,
    /// The computer shapes the values and sends on a virtual MIDI port.
    Computer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleBinding {
    /// Module type: core, button, dial, slider, button3x, dial3x, slider3x, orbiter.
    #[serde(rename = "type")]
    pub kind: String,
    /// Which module of that type, counted in layout order from 0.
    #[serde(default)]
    pub index: usize,
    /// LED colour as "#rrggbb".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub controls: BTreeMap<String, ControlBinding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ControlBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// LED colour as "#rrggbb" (one LED of a 3x module).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Continuous outputs, for faders, dials and tilt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<Output>,
    /// What a button does.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "action_or_legacy")]
    pub action: Option<ButtonAction>,
    /// Read from older files and dropped.
    #[serde(default, skip_serializing, rename = "layers")]
    old_layers: Legacy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<InputConditioning>,
    /// For dials: share of the full range covered by one tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tick_size: Option<f32>,
}

/// Something older files carried that is no longer used. Reads anything,
/// writes nothing.
#[derive(Debug, Clone, Copy, Default)]
struct Legacy;

impl PartialEq for Legacy {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<'de> Deserialize<'de> for Legacy {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(d).map(|_| Legacy)
    }
}

/// Reads a button action; the layer actions of older files read as none.
fn action_or_legacy<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<ButtonAction>, D::Error> {
    let Some(value) = Option::<serde_json::Value>::deserialize(d)? else {
        return Ok(None);
    };
    if matches!(value.get("type").and_then(|t| t.as_str()), Some("toggle_layer" | "hold_layer")) {
        return Ok(None);
    }
    serde_json::from_value(value).map(Some).map_err(serde::de::Error::custom)
}

/// A small square picture: `size` pixels each way, as base64 of RGBA bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logo {
    pub size: u16,
    pub rgba: String,
}

impl Logo {
    /// The RGBA bytes, when the picture is well formed.
    pub fn pixels(&self) -> Result<Vec<u8>> {
        if !(8..=128).contains(&self.size) {
            bail!("logo size {} is outside 8 to 128", self.size);
        }
        let bytes = base64_decode(&self.rgba).context("logo is not valid base64")?;
        if bytes.len() != self.size as usize * self.size as usize * 4 {
            bail!("logo data does not match its size");
        }
        Ok(bytes)
    }
}

fn base64_decode(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => bail!("unexpected character"),
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Output {
    Cc {
        cc: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
        /// Value sent with the fader fully down (0 to 127).
        #[serde(default)]
        min: f32,
        /// Value sent with the fader fully up (0 to 127).
        #[serde(default = "default_max")]
        max: f32,
        #[serde(default)]
        curve: Curve,
        #[serde(default)]
        invert: bool,
        /// 7 for a normal controller, 14 to also send the fine part on `cc + 32`.
        #[serde(default = "default_bits")]
        bits: u8,
    },
    PitchBend {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
        /// Bend with the fader fully down, -1.0 to 1.0.
        #[serde(default = "default_bend_min")]
        min: f32,
        /// Bend with the fader fully up, -1.0 to 1.0.
        #[serde(default = "default_bend_max")]
        max: f32,
        #[serde(default)]
        curve: Curve,
        #[serde(default)]
        invert: bool,
    },
    ChannelPressure {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
        #[serde(default)]
        min: f32,
        #[serde(default = "default_max")]
        max: f32,
        #[serde(default)]
        curve: Curve,
        #[serde(default)]
        invert: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ButtonMode {
    /// On while held.
    #[default]
    Momentary,
    /// Each press flips between on and off.
    Toggle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ButtonAction {
    /// Switches to the next profile in the list.
    NextProfile,
    /// Switches to the previous profile in the list.
    PreviousProfile,
    /// Switches to the profile kept in `file`.
    Profile { file: String },
    Cc {
        cc: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
        #[serde(default = "default_on")]
        on: u8,
        #[serde(default)]
        off: u8,
        #[serde(default)]
        mode: ButtonMode,
    },
    Note {
        note: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
        #[serde(default = "default_velocity")]
        velocity: u8,
    },
    ProgramChange {
        program: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<u8>,
    },
}

fn default_channel() -> u8 {
    1
}
fn default_max() -> f32 {
    127.0
}
fn default_bits() -> u8 {
    7
}
fn default_bend_min() -> f32 {
    -1.0
}
fn default_bend_max() -> f32 {
    1.0
}
fn default_on() -> u8 {
    127
}
fn default_velocity() -> u8 {
    100
}

/// Parses "#rrggbb" into the value the Core's LEDs take (r, g << 8, b << 16).
pub fn parse_color(text: &str) -> Result<u32> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("colour \"{text}\" is not of the form #rrggbb");
    }
    let n = u32::from_str_radix(hex, 16)?;
    let (r, g, b) = ((n >> 16) & 0xFF, (n >> 8) & 0xFF, n & 0xFF);
    Ok(r | g << 8 | b << 16)
}

fn check_channel(channel: Option<u8>, place: &str) -> Result<()> {
    if let Some(ch) = channel {
        if !(1..=16).contains(&ch) {
            bail!("{place}: MIDI channel {ch} is outside 1 to 16");
        }
    }
    Ok(())
}

fn check_seven_bit(value: u8, what: &str, place: &str) -> Result<()> {
    if value > 127 {
        bail!("{place}: {what} {value} is outside 0 to 127");
    }
    Ok(())
}

impl Output {
    fn validate(&self, place: &str) -> Result<()> {
        match self {
            Output::Cc { cc, channel, min, max, bits, .. } => {
                check_channel(*channel, place)?;
                check_seven_bit(*cc, "controller", place)?;
                if !(0.0..=127.0).contains(min) || !(0.0..=127.0).contains(max) {
                    bail!("{place}: min and max must be within 0 to 127");
                }
                match bits {
                    7 => {}
                    14 if *cc < 32 => {}
                    14 => bail!("{place}: 14-bit output needs a controller below 32"),
                    other => bail!("{place}: bits must be 7 or 14, not {other}"),
                }
            }
            Output::PitchBend { channel, min, max, .. } => {
                check_channel(*channel, place)?;
                if !(-1.0..=1.0).contains(min) || !(-1.0..=1.0).contains(max) {
                    bail!("{place}: pitch bend min and max must be within -1 to 1");
                }
            }
            Output::ChannelPressure { channel, min, max, .. } => {
                check_channel(*channel, place)?;
                if !(0.0..=127.0).contains(min) || !(0.0..=127.0).contains(max) {
                    bail!("{place}: min and max must be within 0 to 127");
                }
            }
        }
        Ok(())
    }
}

impl ButtonAction {
    /// Whether the action changes the profile instead of sending MIDI.
    pub fn switches_profile(&self) -> bool {
        matches!(
            self,
            ButtonAction::NextProfile | ButtonAction::PreviousProfile | ButtonAction::Profile { .. }
        )
    }

    fn validate(&self, place: &str) -> Result<()> {
        match self {
            ButtonAction::NextProfile | ButtonAction::PreviousProfile => {}
            ButtonAction::Profile { file } => {
                if file.is_empty() {
                    bail!("{place}: no profile is named");
                }
            }
            ButtonAction::Cc { cc, channel, on, off, .. } => {
                check_channel(*channel, place)?;
                check_seven_bit(*cc, "controller", place)?;
                check_seven_bit(*on, "on value", place)?;
                check_seven_bit(*off, "off value", place)?;
            }
            ButtonAction::Note { note, channel, velocity } => {
                check_channel(*channel, place)?;
                check_seven_bit(*note, "note", place)?;
                check_seven_bit(*velocity, "velocity", place)?;
            }
            ButtonAction::ProgramChange { program, channel } => {
                check_channel(*channel, place)?;
                check_seven_bit(*program, "program", place)?;
            }
        }
        Ok(())
    }
}

fn validate_assignment(
    color: Option<&str>,
    outputs: &[Output],
    action: Option<&ButtonAction>,
    place: &str,
) -> Result<()> {
    if let Some(color) = color {
        parse_color(color).with_context(|| place.to_owned())?;
    }
    for output in outputs {
        output.validate(place)?;
    }
    if let Some(action) = action {
        action.validate(place)?;
    }
    Ok(())
}

impl Profile {
    pub fn from_json(text: &str) -> Result<Self> {
        let profile: Profile = serde_json::from_str(text).context("profile is not valid")?;
        profile.validate()?;
        Ok(profile)
    }

    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read profile {}", path.display()))?;
        Self::from_json(&text).with_context(|| format!("in {}", path.display()))
    }

    pub fn builtin() -> Self {
        Self::from_json(DEFAULT_PROFILE_JSON).expect("built-in profile is valid")
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_fields()?;
        if self.route == Route::Core {
            if let Some(issue) = self.firmware_issues().first() {
                bail!("route \"core\" cannot do this: {issue}");
            }
        }
        Ok(())
    }

    fn validate_fields(&self) -> Result<()> {
        check_channel(Some(self.midi_channel), "profile")?;
        if let Some(logo) = &self.logo {
            logo.pixels()?;
        }
        for module in &self.modules {
            let known = ["core", "button", "dial", "slider", "button3x", "dial3x", "slider3x", "orbiter"];
            if !known.contains(&module.kind.as_str()) {
                bail!("module type \"{}\" is not one of {}", module.kind, known.join(", "));
            }
            if let Some(color) = &module.color {
                parse_color(color).with_context(|| format!("{} {}", module.kind, module.index))?;
            }
            let names = module_kind(&module.kind).control_names();
            for (name, control) in &module.controls {
                let place = format!("{} {} {}", module.kind, module.index, name);
                if !names.contains(&name.as_str()) {
                    bail!("{place}: a {} has no control of that name ({})", module.kind, names.join(", "));
                }
                validate_assignment(
                    control.color.as_deref(),
                    &control.outputs,
                    control.action.as_ref(),
                    &place,
                )?;
                if let Some(input) = &control.input {
                    if input.high <= input.low {
                        bail!("{place}: input high must be above low");
                    }
                }
            }
        }
        Ok(())
    }

    /// Reasons the Core cannot carry this profile out by itself; empty when
    /// it can.
    pub fn firmware_issues(&self) -> Vec<String> {
        let mut issues = Vec::new();
        for module in &self.modules {
            let kind = module_kind(&module.kind);
            for (name, control) in &module.controls {
                let place = format!("{} {} {name}", module.kind, module.index);
                for output in &control.outputs {
                    if let Err(why) = crate::firmware::output_config(
                        kind,
                        name,
                        output,
                        control.input.as_ref(),
                        self.midi_channel,
                    ) {
                        issues.push(format!("{place}: {why}"));
                    }
                }
                if let Some(action) = &control.action {
                    if let Err(why) = crate::firmware::action_config(kind, name, action, self.midi_channel) {
                        issues.push(format!("{place}: {why}"));
                    }
                }
            }
        }
        issues
    }

    /// The route in force: `Core` or `Computer`, never `Auto`.
    pub fn resolved_route(&self) -> Route {
        match self.route {
            Route::Auto if self.firmware_issues().is_empty() => Route::Core,
            Route::Auto => Route::Computer,
            other => other,
        }
    }
}

/// The module kind a profile's type name stands for.
pub fn module_kind(name: &str) -> crate::layout::ModuleKind {
    use crate::layout::ModuleKind::*;
    match name {
        "core" => Core,
        "button" => Button,
        "dial" => Dial,
        "slider" => Slider,
        "button3x" => Button3x,
        "dial3x" => Dial3x,
        "slider3x" => Slider3x,
        "orbiter" => Orbiter,
        _ => Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_profile_loads() {
        let p = Profile::builtin();
        assert_eq!(p.midi_channel, 1);
        assert!(p.modules.iter().any(|m| m.kind == "slider3x"));
        assert!(p.logo.as_ref().is_some_and(|l| l.pixels().is_ok()));
    }

    #[test]
    fn older_files_with_layers_still_load() {
        let text = r#"{"name":"x","pickup":true,"modules":[
            {"type":"slider3x","controls":{"slider3":{"outputs":[{"type":"cc","cc":21}],
                "layers":{"volume":{"outputs":[{"type":"cc","cc":7}]}}}}},
            {"type":"core","controls":{"button1":{"action":{"type":"toggle_layer","layer":"volume"}}}}]}"#;
        let p = Profile::from_json(text).unwrap();
        assert_eq!(p.modules[1].controls["button1"].action, None);
        assert!(!serde_json::to_string(&p).unwrap().contains("layer"));
    }

    #[test]
    fn a_logo_must_match_its_size() {
        let text = r#"{"name":"x","logo":{"size":8,"rgba":"AAAA"}}"#;
        assert!(Profile::from_json(text).is_err());
    }

    #[test]
    fn profile_survives_a_round_trip() {
        let p = Profile::builtin();
        let text = serde_json::to_string_pretty(&p).unwrap();
        assert_eq!(Profile::from_json(&text).unwrap(), p);
    }

    #[test]
    fn unknown_control_name_is_refused() {
        let text = r#"{"name":"x","modules":[{"type":"slider3x","controls":{"slider4":{}}}]}"#;
        let err = Profile::from_json(text).unwrap_err();
        assert!(format!("{err:#}").contains("no control of that name"));
    }

    #[test]
    fn fourteen_bit_needs_a_low_controller() {
        let text = r#"{"name":"x","modules":[{"type":"slider","controls":{"slider":
            {"outputs":[{"type":"cc","cc":40,"bits":14}]}}}]}"#;
        assert!(Profile::from_json(text).is_err());
    }

    #[test]
    fn plain_profiles_run_in_the_core_and_shaped_ones_on_the_computer() {
        assert_eq!(Profile::builtin().resolved_route(), Route::Core);
        let shaped = r#"{"name":"x","modules":[{"type":"slider3x","controls":{"slider1":
            {"outputs":[{"type":"cc","cc":1,"max":100}]}}}]}"#;
        assert_eq!(Profile::from_json(shaped).unwrap().resolved_route(), Route::Computer);
        let forced = shaped.replace(r#""name":"x","#, r#""name":"x","route":"core","#);
        let err = Profile::from_json(&forced).unwrap_err();
        assert!(format!("{err:#}").contains("needs the computer"));
    }

    #[test]
    fn colour_is_packed_red_first() {
        assert_eq!(parse_color("#ff8001").unwrap(), 0xFF | 0x80 << 8 | 0x01 << 16);
        assert!(parse_color("red").is_err());
    }
}
