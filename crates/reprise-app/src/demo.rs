//! A pretend controller for trying the window without hardware
//! (`reprise-app --demo`): a Core with a 3x slider whose faders drift and
//! whose second button (next profile) is pressed now and then.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use reprise_core::device::{Device, DeviceEvent};
use reprise_core::protocol::{DeviceMsg, HostMsg, InputEvent, Node, VersionInfo};

pub struct Demo {
    started: Instant,
    last: Instant,
    queue: VecDeque<DeviceEvent>,
    pressed: bool,
}

impl Default for Demo {
    fn default() -> Self {
        Self::new()
    }
}

impl Demo {
    pub fn new() -> Self {
        let slider = Node { local_id: 1, type_id: 10, uuid: vec![], children: vec![] };
        let root =
            Node { local_id: 0, type_id: 25, uuid: vec![], children: vec![Some(slider), None, None, None] };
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
        Demo { started: Instant::now(), last: Instant::now(), queue, pressed: false }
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
        }
    }

    pub fn try_recv(&mut self) -> Option<DeviceEvent> {
        match self {
            Link::Device(d) => d.events().try_recv().ok(),
            Link::Demo(demo) => demo.queue.pop_front(),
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
        }
    }

    pub fn send_batch(&mut self, messages: Vec<HostMsg>) {
        if let Link::Device(d) = self {
            d.send_batch(messages);
        }
    }
}
