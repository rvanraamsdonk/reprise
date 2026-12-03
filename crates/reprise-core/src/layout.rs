//! Module types and how each one reports its controls.

use crate::protocol::Node;

/// The kinds of module a Core can report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModuleKind {
    Core,
    Button,
    Dial,
    Slider,
    Button3x,
    Dial3x,
    Slider3x,
    Orbiter,
    Unknown,
}

impl ModuleKind {
    pub fn from_type_id(type_id: u8) -> Self {
        match type_id {
            0 | 128 | 25 => ModuleKind::Core,
            1 | 129 => ModuleKind::Button,
            2 | 130 => ModuleKind::Dial,
            3 | 131 => ModuleKind::Slider,
            8 => ModuleKind::Button3x,
            9 => ModuleKind::Dial3x,
            10 => ModuleKind::Slider3x,
            24 => ModuleKind::Orbiter,
            _ => ModuleKind::Unknown,
        }
    }

    /// The name profiles use for this module type.
    pub fn key(self) -> &'static str {
        match self {
            ModuleKind::Core => "core",
            ModuleKind::Button => "button",
            ModuleKind::Dial => "dial",
            ModuleKind::Slider => "slider",
            ModuleKind::Button3x => "button3x",
            ModuleKind::Dial3x => "dial3x",
            ModuleKind::Slider3x => "slider3x",
            ModuleKind::Orbiter => "orbiter",
            ModuleKind::Unknown => "unknown",
        }
    }

    /// Whether the module has three LEDs that are set one by one.
    pub fn has_sub_leds(self) -> bool {
        matches!(self, ModuleKind::Button3x | ModuleKind::Dial3x | ModuleKind::Slider3x)
    }

    /// Whether this crate's decoding of the module was checked on hardware.
    pub fn verified(self) -> bool {
        matches!(self, ModuleKind::Core | ModuleKind::Slider3x)
    }

    /// Control names, in the order of the module's LEDs where it has several.
    pub fn control_names(self) -> &'static [&'static str] {
        match self {
            ModuleKind::Core => &["button1", "button2"],
            ModuleKind::Button => &["button"],
            ModuleKind::Dial => &["dial", "press"],
            ModuleKind::Slider => &["slider"],
            ModuleKind::Button3x => &["button1", "button2", "button3"],
            ModuleKind::Dial3x => &["dial1", "dial2", "dial3", "press1", "press2", "press3"],
            ModuleKind::Slider3x => &["slider1", "slider2", "slider3"],
            ModuleKind::Orbiter => &["ring", "x", "y"],
            ModuleKind::Unknown => &[],
        }
    }
}

/// What a control reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlValue {
    /// Absolute position, 0 to 255 (faders, Orbiter tilt).
    Position(u8),
    Pressed(bool),
    /// Signed steps since the last report (dials, Orbiter ring).
    Ticks(i8),
}

fn byte(v: &[u8], index: usize) -> u8 {
    v.get(index).copied().unwrap_or(0)
}

fn bit(v: &[u8], index: usize, bit: u8) -> bool {
    byte(v, index) & (1 << bit) != 0
}

/// Splits a module's raw input bytes into named control values.
pub fn read_controls(kind: ModuleKind, v: &[u8]) -> Vec<(&'static str, ControlValue)> {
    use ControlValue::*;
    match kind {
        ModuleKind::Core => vec![("button1", Pressed(bit(v, 0, 0))), ("button2", Pressed(bit(v, 0, 1)))],
        ModuleKind::Button => vec![("button", Pressed(byte(v, 0) != 0))],
        ModuleKind::Slider => vec![("slider", Position(byte(v, 0)))],
        ModuleKind::Dial => vec![("dial", Ticks(byte(v, 4) as i8)), ("press", Pressed(byte(v, 0) != 0))],
        ModuleKind::Button3x => vec![
            ("button1", Pressed(bit(v, 0, 0))),
            ("button2", Pressed(bit(v, 0, 1))),
            ("button3", Pressed(bit(v, 0, 2))),
        ],
        ModuleKind::Dial3x => vec![
            ("dial1", Ticks(byte(v, 1) as i8)),
            ("dial2", Ticks(byte(v, 2) as i8)),
            ("dial3", Ticks(byte(v, 3) as i8)),
            ("press1", Pressed(bit(v, 0, 0))),
            ("press2", Pressed(bit(v, 0, 1))),
            ("press3", Pressed(bit(v, 0, 2))),
        ],
        ModuleKind::Slider3x => vec![
            ("slider1", Position(byte(v, 1))),
            ("slider2", Position(byte(v, 2))),
            ("slider3", Position(byte(v, 3))),
        ],
        ModuleKind::Orbiter => vec![
            ("ring", Ticks(byte(v, 0) as i8)),
            // Tilt is a signed byte around zero; shift it to 0..255.
            ("x", Position((byte(v, 5) as i8 as i16 + 128) as u8)),
            ("y", Position((byte(v, 6) as i8 as i16 + 128) as u8)),
        ],
        ModuleKind::Unknown => Vec::new(),
    }
}

/// A module as it sits in the layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    pub local_id: u8,
    pub type_id: u8,
    pub kind: ModuleKind,
    /// Position among modules of the same kind, in layout order.
    pub index: usize,
    pub uuid: Vec<u8>,
    pub depth: usize,
    /// The module this one plugs into, and on which of its connectors.
    pub parent: Option<(u8, usize)>,
}

/// The modules of a layout tree, depth first in connector order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    pub modules: Vec<Module>,
}

impl Layout {
    pub fn from_root(root: &Node) -> Self {
        fn walk(node: &Node, depth: usize, parent: Option<(u8, usize)>, out: &mut Vec<Module>) {
            let kind = ModuleKind::from_type_id(node.type_id);
            let index = out.iter().filter(|m| m.kind == kind).count();
            out.push(Module {
                local_id: node.local_id,
                type_id: node.type_id,
                kind,
                index,
                uuid: node.uuid.clone(),
                depth,
                parent,
            });
            for (connector, child) in node.children.iter().enumerate() {
                if let Some(child) = child {
                    walk(child, depth + 1, Some((node.local_id, connector)), out);
                }
            }
        }
        let mut modules = Vec::new();
        walk(root, 0, None, &mut modules);
        Layout { modules }
    }

    pub fn module(&self, local_id: u8) -> Option<&Module> {
        self.modules.iter().find(|m| m.local_id == local_id)
    }

    pub fn find(&self, kind: ModuleKind, index: usize) -> Option<&Module> {
        self.modules.iter().find(|m| m.kind == kind && m.index == index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider3x_reads_bytes_one_to_three() {
        // Captured from hardware: faders at 30, 1 and 34.
        let got = read_controls(ModuleKind::Slider3x, &[0, 30, 1, 34, 0, 0, 0, 0]);
        assert_eq!(
            got,
            vec![
                ("slider1", ControlValue::Position(30)),
                ("slider2", ControlValue::Position(1)),
                ("slider3", ControlValue::Position(34)),
            ]
        );
    }

    #[test]
    fn core_buttons_are_a_bit_mask() {
        let got = read_controls(ModuleKind::Core, &[0b10, 0, 0, 0]);
        assert_eq!(got[0], ("button1", ControlValue::Pressed(false)));
        assert_eq!(got[1], ("button2", ControlValue::Pressed(true)));
    }

    #[test]
    fn essential_keys_are_a_bit_mask() {
        let got = read_controls(ModuleKind::Button3x, &[0b101, 0, 0, 0]);
        assert_eq!(got[0].1, ControlValue::Pressed(true));
        assert_eq!(got[1].1, ControlValue::Pressed(false));
        assert_eq!(got[2].1, ControlValue::Pressed(true));
    }

    #[test]
    fn dial_module_reads_three_turns_and_pushes() {
        let got = read_controls(ModuleKind::Dial3x, &[0b010, 1, 0xff, 0, 0, 0, 0, 0]);
        assert_eq!(got[0], ("dial1", ControlValue::Ticks(1)));
        assert_eq!(got[1], ("dial2", ControlValue::Ticks(-1)));
        assert_eq!(got[2], ("dial3", ControlValue::Ticks(0)));
        assert_eq!(got[4], ("press2", ControlValue::Pressed(true)));
    }

    #[test]
    fn orbiter_tilt_rests_in_the_middle() {
        let got = read_controls(ModuleKind::Orbiter, &[0xfe, 0, 0, 0, 0, 0, 127, 0]);
        assert_eq!(got[0], ("ring", ControlValue::Ticks(-2)));
        assert_eq!(got[1], ("x", ControlValue::Position(128)));
        assert_eq!(got[2], ("y", ControlValue::Position(255)));
    }

    #[test]
    fn every_lineup_module_has_a_type() {
        for (id, kind) in [
            (25, ModuleKind::Core),
            (8, ModuleKind::Button3x),
            (9, ModuleKind::Dial3x),
            (10, ModuleKind::Slider3x),
            (24, ModuleKind::Orbiter),
        ] {
            assert_eq!(ModuleKind::from_type_id(id), kind);
            assert!(!kind.control_names().is_empty());
        }
    }

    #[test]
    fn short_reports_do_not_panic() {
        assert_eq!(read_controls(ModuleKind::Slider3x, &[]).len(), 3);
    }

    #[test]
    fn layout_counts_modules_per_kind() {
        let leaf = |id, t| Node { local_id: id, type_id: t, uuid: vec![], children: vec![] };
        let root = Node {
            local_id: 0,
            type_id: 25,
            uuid: vec![],
            children: vec![Some(leaf(1, 10)), None, Some(leaf(2, 10)), Some(leaf(3, 9))],
        };
        let layout = Layout::from_root(&root);
        assert_eq!(layout.modules.len(), 4);
        assert_eq!(layout.find(ModuleKind::Slider3x, 1).unwrap().local_id, 2);
        assert_eq!(layout.find(ModuleKind::Dial3x, 0).unwrap().local_id, 3);
        assert!(layout.find(ModuleKind::Slider3x, 2).is_none());
        assert_eq!(layout.module(2).unwrap().parent, Some((0, 2)));
    }
}
