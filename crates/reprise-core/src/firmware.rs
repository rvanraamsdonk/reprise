//! Assignments the Core can carry out by itself.
//!
//! The firmware can turn a control straight into MIDI on its own USB MIDI
//! port ("Monogram MIDI"). That needs no virtual MIDI port on the computer,
//! but the firmware cannot shape values: no curves, ranges or 14-bit output.

use crate::layout::ModuleKind;
use crate::profile::{ButtonAction, ButtonMode, Output};
use crate::shaping::{Curve, InputConditioning};

/// The 10-byte configuration of a firmware action.
pub type ActionConfig = [u8; 10];

const CLASS_MIDI: u8 = 1;
const STYLE_NOTE: u8 = 0;
const STYLE_CC_MOMENTARY: u8 = 1;
const STYLE_PROGRAM_CHANGE: u8 = 2;
const STYLE_CC_FROM_POSITION: u8 = 4;
const STYLE_PRESSURE_FROM_POSITION: u8 = 6;
const STYLE_CC_TOGGLE: u8 = 65;
const STYLE_CC_ONE_SHOT: u8 = 129;

/// Which byte of a module's input report a fader position sits in.
fn position_byte(kind: ModuleKind, control: &str) -> Option<u8> {
    match (kind, control) {
        (ModuleKind::Slider, "slider") => Some(0),
        (ModuleKind::Slider3x, "slider1") => Some(1),
        (ModuleKind::Slider3x, "slider2") => Some(2),
        (ModuleKind::Slider3x, "slider3") => Some(3),
        _ => None,
    }
}

/// Byte and bit of a button, packed the way an action wants it.
fn button_source(kind: ModuleKind, control: &str) -> Option<u8> {
    let bit = match (kind, control) {
        (ModuleKind::Button, "button") => 0,
        (ModuleKind::Core | ModuleKind::Button3x, "button1") => 0,
        (ModuleKind::Core | ModuleKind::Button3x, "button2") => 1,
        (ModuleKind::Button3x, "button3") => 2,
        _ => return None,
    };
    Some(bit << 4)
}

fn channel_index(channel: Option<u8>, default_channel: u8) -> u8 {
    channel.unwrap_or(default_channel).clamp(1, 16) - 1
}

fn is_plain(min: f32, max: f32, curve: &Curve, invert: bool) -> bool {
    min == 0.0 && max == 127.0 && *curve == Curve::Linear && !invert
}

/// The firmware action for a continuous output, or why there is none.
pub fn output_config(
    kind: ModuleKind,
    control: &str,
    output: &Output,
    input: Option<&InputConditioning>,
    default_channel: u8,
) -> Result<ActionConfig, String> {
    let Some(byte) = position_byte(kind, control) else {
        return Err(format!("{} {control} cannot send from the Core yet", kind.key()));
    };
    if input.is_some() {
        return Err("custom input settings need the computer".into());
    }
    let mut config = [0u8; 10];
    config[0] = CLASS_MIDI;
    config[1] = byte;
    match output {
        Output::Cc { cc, channel, min, max, curve, invert, bits } => {
            if *bits != 7 || !is_plain(*min, *max, curve, *invert) {
                return Err("a range, curve, invert or 14-bit output needs the computer".into());
            }
            config[2] = channel_index(*channel, default_channel);
            config[3] = STYLE_CC_FROM_POSITION;
            config[4] = *cc;
        }
        Output::ChannelPressure { channel, min, max, curve, invert } => {
            if !is_plain(*min, *max, curve, *invert) {
                return Err("a range, curve or invert needs the computer".into());
            }
            config[2] = channel_index(*channel, default_channel);
            config[3] = STYLE_PRESSURE_FROM_POSITION;
        }
        Output::PitchBend { .. } => return Err("pitch bend from a fader needs the computer".into()),
    }
    Ok(config)
}

/// The firmware action for a button, `None` for actions the computer keeps
/// (layers), or why there is none.
pub fn action_config(
    kind: ModuleKind,
    control: &str,
    action: &ButtonAction,
    default_channel: u8,
) -> Result<Option<ActionConfig>, String> {
    if matches!(action, ButtonAction::ToggleLayer { .. } | ButtonAction::HoldLayer { .. }) {
        return Ok(None);
    }
    let Some(source) = button_source(kind, control) else {
        return Err(format!("{} {control} cannot send from the Core yet", kind.key()));
    };
    let mut config = [0u8; 10];
    config[0] = CLASS_MIDI;
    config[1] = source;
    match action {
        ButtonAction::Cc { cc, channel, on, off, mode } => {
            config[2] = channel_index(*channel, default_channel);
            config[3] = match mode {
                _ if on == off => STYLE_CC_ONE_SHOT,
                ButtonMode::Momentary => STYLE_CC_MOMENTARY,
                ButtonMode::Toggle => STYLE_CC_TOGGLE,
            };
            config[4] = *cc;
            config[5] = *on;
            config[6] = *off;
        }
        ButtonAction::Note { note, channel, velocity } => {
            config[2] = channel_index(*channel, default_channel);
            config[3] = STYLE_NOTE;
            config[4] = *note;
            config[5] = *velocity;
        }
        ButtonAction::ProgramChange { program, channel } => {
            config[2] = channel_index(*channel, default_channel);
            config[3] = STYLE_PROGRAM_CHANGE;
            config[4] = *program;
        }
        ButtonAction::ToggleLayer { .. } | ButtonAction::HoldLayer { .. } => unreachable!(),
    }
    Ok(Some(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(number: u8) -> Output {
        Output::Cc {
            cc: number,
            channel: None,
            min: 0.0,
            max: 127.0,
            curve: Curve::Linear,
            invert: false,
            bits: 7,
        }
    }

    #[test]
    fn plain_fader_controller() {
        let config = output_config(ModuleKind::Slider3x, "slider2", &cc(11), None, 3).unwrap();
        assert_eq!(config, [1, 2, 2, 4, 11, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn shaped_output_is_refused() {
        let shaped = Output::Cc {
            cc: 1,
            channel: None,
            min: 20.0,
            max: 127.0,
            curve: Curve::Linear,
            invert: false,
            bits: 7,
        };
        assert!(output_config(ModuleKind::Slider3x, "slider1", &shaped, None, 1).is_err());
        assert!(output_config(ModuleKind::Dial, "dial", &cc(1), None, 1).is_err());
    }

    #[test]
    fn button_note_uses_the_button_bit() {
        let action = ButtonAction::Note { note: 60, channel: Some(2), velocity: 100 };
        let config = action_config(ModuleKind::Core, "button2", &action, 1).unwrap().unwrap();
        assert_eq!(config, [1, 1 << 4, 1, 0, 60, 100, 0, 0, 0, 0]);
    }

    #[test]
    fn layer_buttons_stay_on_the_computer() {
        let action = ButtonAction::ToggleLayer { layer: "x".into() };
        assert_eq!(action_config(ModuleKind::Core, "button1", &action, 1), Ok(None));
    }
}
