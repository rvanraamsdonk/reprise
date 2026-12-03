//! A pretend controller for trying the window without hardware
//! (`reprise-app --demo`): a Core with every module of the last lineup. The
//! faders drift, the first dial turns, and the Core's second button (next
//! profile) is pressed now and then.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use reprise_core::device::{Device, DeviceEvent};
use reprise_core::protocol::{DeviceMsg, HostMsg, InputEvent, Node, VersionInfo};

pub struct Demo {
    started: Instant,
    last: Instant,
    queue: VecDeque<DeviceEvent>,
    pressed: bool,
    turned: u32,
}

impl Default for Demo {
    fn default() -> Self {
        Self::new()
    }
}

impl Demo {
    pub fn new() -> Self {
        let leaf = |local_id, type_id| Node { local_id, type_id, uuid: vec![], children: vec![] };
        let mut slider = leaf(1, 10);
        slider.children = vec![Some(leaf(2, 9)), None, None, None];
        let mut keys = leaf(3, 8);
        keys.children = vec![Some(leaf(4, 24)), None, None, None];
        let root = Node {
            local_id: 0,
            type_id: 25,
            uuid: vec![],
            children: vec![Some(slider), Some(keys), None, None],
        };
        let version = VersionInfo {
            version: "demo".into(),
            build_info: String::new(),
            build_machine: String::new(),
            api_level: 0,
            mcu_uid: vec![],
        };
        let queue = VecDeque::from([
            DeviceEvent::Connected { port: "demo".into() },
            DeviceEvent::Message(DeviceMsg::Version(version)),
            DeviceEvent::Message(DeviceMsg::Layout(root)),
        ]);
        Demo { started: Instant::now(), last: Instant::now(), queue, pressed: false, turned: 0 }
    }

    fn tick(&mut self) {
        if self.last.elapsed() < Duration::from_millis(40) {
            return;
        }
        self.last = Instant::now();
        let t = self.started.elapsed().as_secs_f32();
        let pos = |speed: f32, phase: f32| (((t * speed + phase).sin() * 0.5 + 0.5) * 255.0) as u8;
        let v = vec![0, pos(0.7, 0.0), pos(0.4, 1.0), pos(0.25, 2.0)];
        let mut events = vec![InputEvent { id: 1, v }];
        let second = t as u32;
        if second != self.turned {
            self.turned = second;
            let step = if second % 8 < 4 { 1 } else { 0xff };
            events.push(InputEvent { id: 2, v: vec![0, step, 0, 0] });
        }
        let press = (t % 45.0) > 44.7;
        if press != self.pressed {
            self.pressed = press;
            events.push(InputEvent { id: 0, v: vec![(press as u8) << 1] });
        }
        self.queue.push_back(DeviceEvent::Message(DeviceMsg::Input { events, noop: false }));
    }
}

/// The controller, real or pretend.
pub enum Link {
    Device(Device),
    Demo(Demo),
    /// Reprise is switched off: nothing comes in, nothing goes out.
    Off,
}

impl Link {
    pub fn recv(&mut self, timeout: Duration) -> Option<DeviceEvent> {
        match self {
            Link::Device(d) => d.events().recv_timeout(timeout).ok(),
            Link::Demo(demo) => {
                if demo.queue.is_empty() {
                    std::thread::sleep(timeout);
                    demo.tick();
                }
                demo.queue.pop_front()
            }
            Link::Off => {
                std::thread::sleep(timeout);
                None
            }
        }
    }

    pub fn try_recv(&mut self) -> Option<DeviceEvent> {
        match self {
            Link::Device(d) => d.events().try_recv().ok(),
            Link::Demo(demo) => demo.queue.pop_front(),
            Link::Off => None,
        }
    }

    pub fn send(&mut self, message: HostMsg) {
        match self {
            Link::Device(d) => d.send(message),
            Link::Demo(demo) => {
                if let HostMsg::GetState(1) = message {
                    let v = vec![0, 128, 128, 128];
                    demo.queue.push_back(DeviceEvent::Message(DeviceMsg::Input {
                        events: vec![InputEvent { id: 1, v }],
                        noop: true,
                    }));
                }
            }
            Link::Off => {}
        }
    }

    pub fn send_batch(&mut self, messages: Vec<HostMsg>) {
        if let Link::Device(d) = self {
            d.send_batch(messages);
        }
    }
}
