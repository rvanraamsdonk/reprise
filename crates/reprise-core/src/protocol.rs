//! Wire format of the Monogram Core V2 ("Condor") serial protocol.
//!
//! The Core is a USB CDC serial device. Every message is a MessagePack map,
//! sent between two `0x7E` flag bytes. A `0x7E` or `0x7D` inside the payload
//! is sent as `0x7D` followed by the byte XOR `0x20`.

use anyhow::{anyhow, bail, Result};
use rmpv::Value;

pub const USB_VID: u16 = 0x0483;
pub const USB_PID: u16 = 0xA2C5;
pub const BAUD_RATE: u32 = 300_000;

const FLAG: u8 = 0x7E;
const ESCAPE: u8 = 0x7D;
const ESCAPE_XOR: u8 = 0x20;

/// `set_module` key for the LED of a single module.
pub const LED_KEY_MODULE: u8 = 0x02;
/// `set_module` key for one LED of a 3x module; needs a commit afterwards.
pub const LED_KEY_SUBMODULE: u8 = 0x05;
/// Value that commits the sub-module LEDs set with [`LED_KEY_SUBMODULE`].
pub const LED_COMMIT: u32 = 0x7F << 24;

/// Wraps a MessagePack payload in a frame.
pub fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.push(FLAG);
    for &b in payload {
        if b == FLAG || b == ESCAPE {
            out.push(ESCAPE);
            out.push(b ^ ESCAPE_XOR);
        } else {
            out.push(b);
        }
    }
    out.push(FLAG);
    out
}

/// Splits a byte stream into unescaped frame payloads.
#[derive(Default)]
pub struct Deframer {
    current: Vec<u8>,
    escaped: bool,
}

impl Deframer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds received bytes and returns every payload completed by them.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut done = Vec::new();
        for &b in bytes {
            match b {
                FLAG => {
                    if !self.current.is_empty() {
                        done.push(std::mem::take(&mut self.current));
                    }
                    self.escaped = false;
                }
                ESCAPE => self.escaped = true,
                _ => {
                    self.current.push(if self.escaped { b ^ ESCAPE_XOR } else { b });
                    self.escaped = false;
                }
            }
        }
        done
    }
}

/// A message from the computer to the Core.
#[derive(Debug, Clone, PartialEq)]
pub enum HostMsg {
    GetVersion,
    GetLayout,
    /// Keepalive. The Core answers with its layout timestamp.
    GetCheck,
    /// Asks for the current input values of one module.
    GetState(u8),
    SetModule {
        id: u8,
        key: u8,
        value: u32,
    },
    SetBrightness {
        leds: u8,
        display: u8,
    },
    /// Programs an action that the firmware performs by itself (MIDI, HID).
    AddAction {
        id: u32,
        config: [u8; 10],
    },
    ClearAction(u32),
    /// Display control: [`DISPLAY_OFF`] before drawing, [`DISPLAY_ON`] after.
    InvokeDisplay(u8),
    /// Rows `y0..y1` of the 240x240 screen, RGB565 big-endian.
    WriteDisplay {
        y0: u16,
        y1: u16,
        data: Vec<u8>,
    },
}

/// Side of the Core's square display, in pixels.
pub const DISPLAY_SIZE: usize = 240;
pub const DISPLAY_OFF: u8 = 0x03;
pub const DISPLAY_ON: u8 = 0x04;

impl HostMsg {
    pub fn to_value(&self) -> Value {
        let (key, value): (&str, Value) = match self {
            HostMsg::GetVersion => ("get_version", true.into()),
            HostMsg::GetLayout => ("get_layout", true.into()),
            HostMsg::GetCheck => ("get_check", true.into()),
            HostMsg::GetState(id) => ("get_state", (*id).into()),
            HostMsg::SetModule { id, key, value } => {
                ("set_module", Value::Array(vec![(*id).into(), (*key).into(), (*value).into()]))
            }
            HostMsg::SetBrightness { leds, display } => {
                ("set_brightness", Value::Array(vec![(*leds).into(), (*display).into()]))
            }
            HostMsg::AddAction { id, config } => (
                "add_action",
                Value::Array(vec![(*id).into(), Value::Array(config.iter().map(|b| (*b).into()).collect())]),
            ),
            HostMsg::ClearAction(id) => ("clear_action", (*id).into()),
            HostMsg::InvokeDisplay(code) => ("invoke_display", (*code).into()),
            HostMsg::WriteDisplay { y0, y1, data } => (
                "write_display_slow",
                Value::Array(vec![
                    true.into(),
                    0u8.into(),
                    (*y0).into(),
                    (DISPLAY_SIZE as u16).into(),
                    (*y1).into(),
                    Value::Binary(data.clone()),
                ]),
            ),
        };
        Value::Map(vec![(key.into(), value)])
    }

    /// How long the Core needs after this message before the next one.
    pub fn gap(&self) -> std::time::Duration {
        match self {
            // The display takes longer to digest a block of rows.
            HostMsg::WriteDisplay { .. } => std::time::Duration::from_millis(25),
            _ => std::time::Duration::from_millis(10),
        }
    }

    /// The framed bytes to write to the serial port.
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::new();
        rmpv::encode::write_value(&mut payload, &self.to_value()).expect("writing to a Vec cannot fail");
        frame(&payload)
    }
}

/// One module's input report: `v` holds the raw bytes for that module type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputEvent {
    pub id: u8,
    pub v: Vec<u8>,
}

/// A node of the module tree the Core reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub local_id: u8,
    pub type_id: u8,
    pub uuid: Vec<u8>,
    /// One entry per connector; `None` where nothing is attached.
    pub children: Vec<Option<Node>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct VersionInfo {
    pub version: String,
    pub build_info: String,
    pub build_machine: String,
    pub api_level: i64,
    pub mcu_uid: Vec<u64>,
}

/// A message from the Core to the computer.
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceMsg {
    Version(VersionInfo),
    Layout(Node),
    /// Layout timestamp; a change means the module tree changed.
    LayoutTime(u64),
    /// `noop` marks a status refresh rather than something the user did.
    Input {
        events: Vec<InputEvent>,
        noop: bool,
    },
    Error(i64),
    /// A key this crate does not interpret, with its value printed as text.
    Other {
        key: String,
        value: String,
    },
}

fn as_u8(value: &Value) -> u8 {
    // Signed values (dial ticks) arrive either as negative integers or as
    // bytes; both map onto the same u8 bit pattern.
    value.as_i64().unwrap_or(0) as u8
}

fn decode_bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::Array(items) => items.iter().map(as_u8).collect(),
        Value::Binary(bytes) => bytes.clone(),
        _ => Vec::new(),
    }
}

fn decode_events(value: &Value) -> Vec<InputEvent> {
    let Value::Array(items) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let Value::Map(fields) = item else {
                return None;
            };
            let mut id = None;
            let mut v = Vec::new();
            for (k, val) in fields {
                match k.as_str() {
                    Some("i") => id = val.as_u64().map(|n| n as u8),
                    Some("v") => v = decode_bytes(val),
                    _ => {}
                }
            }
            id.map(|id| InputEvent { id, v })
        })
        .collect()
}

fn decode_node(value: &Value) -> Option<Node> {
    let Value::Map(fields) = value else {
        return None;
    };
    let mut node = Node { local_id: 0, type_id: 0, uuid: Vec::new(), children: Vec::new() };
    for (k, val) in fields {
        match k.as_str() {
            Some("i") => node.local_id = val.as_u64().unwrap_or(0) as u8,
            Some("t") => node.type_id = val.as_u64().unwrap_or(0) as u8,
            Some("u") => {
                node.uuid = match val {
                    Value::String(s) => s.as_bytes().to_vec(),
                    Value::Binary(b) => b.clone(),
                    _ => Vec::new(),
                }
            }
            Some("c") => {
                if let Value::Array(children) = val {
                    node.children = children.iter().map(decode_node).collect();
                }
            }
            _ => {}
        }
    }
    Some(node)
}

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string()),
        _ => value.to_string(),
    }
}

/// Decodes one unescaped frame payload. A frame can carry several messages.
pub fn decode(payload: &[u8]) -> Result<Vec<DeviceMsg>> {
    let mut reader = payload;
    let value = rmpv::decode::read_value(&mut reader).map_err(|e| anyhow!("bad MessagePack: {e}"))?;
    let Value::Map(fields) = value else { bail!("frame is not a MessagePack map") };

    let mut out = Vec::new();
    let mut version: Option<VersionInfo> = None;
    for (k, val) in &fields {
        let Some(key) = k.as_str() else { continue };
        match key {
            "l" => {
                if let Some(node) = decode_node(val) {
                    out.push(DeviceMsg::Layout(node));
                }
            }
            "l_time" => out.push(DeviceMsg::LayoutTime(val.as_u64().unwrap_or(0))),
            "in" => out.push(DeviceMsg::Input { events: decode_events(val), noop: false }),
            "in_noop" => out.push(DeviceMsg::Input { events: decode_events(val), noop: true }),
            "err" => out.push(DeviceMsg::Error(val.as_i64().unwrap_or(0))),
            "version_core" => version.get_or_insert_with(Default::default).version = text(val),
            "build_info" => version.get_or_insert_with(Default::default).build_info = text(val),
            "build_machine" => version.get_or_insert_with(Default::default).build_machine = text(val),
            "api_level" => version.get_or_insert_with(Default::default).api_level = val.as_i64().unwrap_or(0),
            "mcu_uid" => {
                if let Value::Array(parts) = val {
                    version.get_or_insert_with(Default::default).mcu_uid =
                        parts.iter().map(|p| p.as_u64().unwrap_or(0)).collect();
                }
            }
            // Sent along with the version; of no use to the engine.
            "uptime" | "charge_port" | "reset_cause" | "bkreg" => {}
            other => out.push(DeviceMsg::Other { key: other.to_owned(), value: val.to_string() }),
        }
    }
    if let Some(v) = version {
        out.insert(0, DeviceMsg::Version(v));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_escape_flag_and_escape_bytes() {
        assert_eq!(frame(&[0x01, 0x7E, 0x7D, 0x02]), vec![0x7E, 0x01, 0x7D, 0x5E, 0x7D, 0x5D, 0x02, 0x7E]);
    }

    #[test]
    fn deframer_round_trips_across_chunks() {
        let payload = vec![0x81, 0x7E, 0x00, 0x7D, 0xFF];
        let framed = frame(&payload);
        let mut d = Deframer::new();
        let (a, b) = framed.split_at(3);
        assert!(d.push(a).is_empty());
        assert_eq!(d.push(b), vec![payload]);
    }

    #[test]
    fn deframer_ignores_empty_frames() {
        let mut d = Deframer::new();
        assert_eq!(d.push(&[0x7E, 0x7E, 0x7E, 0x01, 0x7E]), vec![vec![0x01]]);
    }

    #[test]
    fn get_version_matches_the_bytes_the_core_accepts() {
        // {"get_version": true}, verified against a Core V2 on 2026-12-02.
        let mut expected = vec![0x7E, 0x81, 0xAB];
        expected.extend_from_slice(b"get_version");
        expected.extend_from_slice(&[0xC3, 0x7E]);
        assert_eq!(HostMsg::GetVersion.encode(), expected);
    }

    #[test]
    fn get_state_carries_the_module_id() {
        let bytes = HostMsg::GetState(1).encode();
        assert_eq!(&bytes[bytes.len() - 2..], &[0x01, 0x7E]);
    }

    fn pack(value: Value) -> Vec<u8> {
        let mut buf = Vec::new();
        rmpv::encode::write_value(&mut buf, &value).unwrap();
        buf
    }

    fn map(entries: Vec<(&str, Value)>) -> Value {
        Value::Map(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    #[test]
    fn decodes_input_events_and_skips_padding() {
        // Shape captured from a Core + 3x slider.
        let event = map(vec![
            ("i", 1.into()),
            ("v", Value::Array([0, 30, 1, 34, 0, 0, 0, 0].iter().map(|n| (*n).into()).collect())),
        ]);
        let payload = pack(map(vec![("in", Value::Array(vec![event, Value::Nil, Value::Nil]))]));
        assert_eq!(
            decode(&payload).unwrap(),
            vec![DeviceMsg::Input {
                events: vec![InputEvent { id: 1, v: vec![0, 30, 1, 34, 0, 0, 0, 0] }],
                noop: false
            }]
        );
    }

    #[test]
    fn decodes_layout_with_timestamp() {
        let slider = map(vec![
            ("u", "abcde".into()),
            ("i", 1.into()),
            ("t", 10.into()),
            ("c", Value::Array(vec![Value::Nil; 7])),
        ]);
        let core = map(vec![
            ("u", "vwxyz".into()),
            ("i", 0.into()),
            ("t", 25.into()),
            ("c", Value::Array(vec![slider, Value::Nil, Value::Nil, Value::Nil, Value::Nil])),
        ]);
        let msgs = decode(&pack(map(vec![("l", core), ("l_time", 42u64.into())]))).unwrap();
        let DeviceMsg::Layout(root) = &msgs[0] else { panic!("no layout") };
        assert_eq!(root.type_id, 25);
        assert_eq!(root.children.len(), 5);
        assert_eq!(root.children[0].as_ref().unwrap().type_id, 10);
        assert_eq!(msgs[1], DeviceMsg::LayoutTime(42));
    }

    #[test]
    fn negative_ticks_keep_their_bit_pattern() {
        let event = map(vec![("i", 2.into()), ("v", Value::Array(vec![0.into(), (-3).into()]))]);
        let msgs = decode(&pack(map(vec![("in", Value::Array(vec![event]))]))).unwrap();
        let DeviceMsg::Input { events, .. } = &msgs[0] else { panic!() };
        assert_eq!(events[0].v[1] as i8, -3);
    }
}
