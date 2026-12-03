//! The tray icon (Windows) or menu bar icon (macOS) and its menu.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use reprise_app::runtime::{Command, Handle};
use reprise_app::store::Store;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MessageBoxW, PeekMessageW, TranslateMessage, MB_ICONERROR, MB_OK, MSG, PM_REMOVE,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn message_box(text: &str) {
        let (text, title) = (wide(text), wide("Reprise"));
        unsafe {
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }

    pub fn start() {}

    /// Handles the window messages the tray icon needs.
    pub fn pump() {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEventMask};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode};

    pub fn message_box(text: &str) {
        let script = format!(
            "display alert \"Reprise\" message \"{}\" as critical",
            text.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let _ = std::process::Command::new("osascript").args(["-e", &script]).status();
    }

    fn app() -> Option<objc2::rc::Retained<NSApplication>> {
        MainThreadMarker::new().map(NSApplication::sharedApplication)
    }

    /// Runs as a menu bar app: no Dock icon, no main menu.
    pub fn start() {
        if let Some(app) = app() {
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            app.finishLaunching();
        }
    }

    /// Handles the events the menu bar icon needs.
    pub fn pump() {
        let Some(app) = app() else { return };
        let past = NSDate::distantPast();
        // SAFETY: NSDefaultRunLoopMode is a constant string AppKit exports.
        let mode = unsafe { NSDefaultRunLoopMode };
        while let Some(event) =
            app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&past), mode, true)
        {
            app.sendEvent(&event);
        }
    }
}

pub use platform::message_box;

/// The Contenu ring mark with Reprise's dot.
fn icon() -> Icon {
    let rgba = include_bytes!("../ui/icon32.rgba").to_vec();
    Icon::from_rgba(rgba, 32, 32).expect("icon size is valid")
}

struct Menus {
    open: MenuItem,
    follow: CheckMenuItem,
    on: CheckMenuItem,
    quit: MenuItem,
    /// Profile menu entries and the file each stands for.
    profiles: Vec<(CheckMenuItem, String)>,
    /// What the profile entries were built from.
    built_from: (Vec<(String, String)>, String),
}

fn build(store: &Store, runtime: &Handle) -> Result<(Menu, Menus)> {
    let menu = Menu::new();
    let open = MenuItem::new("Open Reprise", true, None);
    let entries: Vec<(String, String)> = store.list().into_iter().map(|e| (e.file, e.name)).collect();
    let active = runtime.live().active;
    let submenu = Submenu::new("Profile", true);
    let mut profiles = Vec::new();
    for (file, name) in &entries {
        let item = CheckMenuItem::new(name, true, *file == active, None);
        submenu.append(&item)?;
        profiles.push((item, file.clone()));
    }
    let follow =
        CheckMenuItem::new("Switch with the program in front", true, store.settings().follow_apps, None);
    let on = CheckMenuItem::new("On", true, runtime.live().connection != "off", None);
    let quit = MenuItem::new("Quit Reprise", true, None);
    menu.append_items(&[
        &open,
        &on,
        &PredefinedMenuItem::separator(),
        &submenu,
        &follow,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;
    Ok((menu, Menus { open, follow, on, quit, profiles, built_from: (entries, active) }))
}

fn tooltip(runtime: &Handle) -> String {
    let live = runtime.live();
    let state = match live.connection.as_str() {
        "connected" => "controller connected",
        "off" => "off",
        _ => "looking for the controller",
    };
    format!("Reprise: {} ({state})", live.profile_name)
}

pub fn run(port: u16, store: Arc<Store>, runtime: Handle) -> Result<()> {
    platform::start();
    let (menu, mut menus) = build(&store, &runtime)?;
    let tray: TrayIcon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(tooltip(&runtime))
        .with_icon(icon())
        .build()?;
    let mut checked = Instant::now();

    loop {
        platform::pump();
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::open_window(port);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == menus.open.id() {
                crate::open_window(port);
            } else if event.id == menus.quit.id() {
                return Ok(());
            } else if event.id == menus.on.id() {
                runtime.send(Command::Power(menus.on.is_checked()));
            } else if event.id == menus.follow.id() {
                let follow = menus.follow.is_checked();
                if let Ok(settings) = store.update_settings(|s| s.follow_apps = follow) {
                    runtime.send(Command::Settings(settings));
                }
            } else if let Some((_, file)) = menus.profiles.iter().find(|(item, _)| event.id == *item.id()) {
                if let Ok(profile) = store.load(file) {
                    let _ = store.update_settings(|s| s.active = Some(file.clone()));
                    runtime.send(Command::Apply { file: file.clone(), profile });
                }
                // A click toggles the item it hits; only the chosen profile stays checked.
                let chosen = file.clone();
                for (item, file) in &menus.profiles {
                    item.set_checked(*file == chosen);
                }
            }
        }
        if checked.elapsed() > Duration::from_secs(1) {
            checked = Instant::now();
            let _ = tray.set_tooltip(Some(tooltip(&runtime)));
            let entries: Vec<(String, String)> = store.list().into_iter().map(|e| (e.file, e.name)).collect();
            let active = runtime.live().active;
            if (entries.clone(), active.clone()) != menus.built_from {
                if let Ok((menu, rebuilt)) = build(&store, &runtime) {
                    tray.set_menu(Some(Box::new(menu)));
                    menus = rebuilt;
                }
            }
            menus.follow.set_checked(store.settings().follow_apps);
            menus.on.set_checked(runtime.live().connection != "off");
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}
