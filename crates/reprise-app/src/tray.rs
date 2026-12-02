//! The Windows tray icon and its menu.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use reprise_app::runtime::{Command, Handle};
use reprise_app::store::Store;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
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

/// Three orange faders on a dark tile.
fn icon() -> Icon {
    const N: usize = 32;
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let i = (y * N + x) * 4;
            // Rounded tile.
            let (dx, dy) = ((x as i32 - 15).abs().max(0), (y as i32 - 15).abs().max(0));
            let corner = dx > 11 && dy > 11 && (dx - 11).pow(2) + (dy - 11).pow(2) > 16;
            if corner {
                continue;
            }
            let mut c = [32u8, 32, 36, 255];
            // Fader tracks at x 8, 15, 22, caps at different heights.
            for (track, cap) in [(8usize, 18usize), (15, 9), (22, 14)] {
                if x >= track && x < track + 2 && (5..27).contains(&y) {
                    c = [90, 90, 96, 255];
                }
                if x + 2 >= track && x < track + 4 && y >= cap && y < cap + 5 {
                    c = [255, 140, 40, 255];
                }
            }
            rgba[i..i + 4].copy_from_slice(&c);
        }
    }
    Icon::from_rgba(rgba, N as u32, N as u32).expect("icon size is valid")
}

struct Menus {
    open: MenuItem,
    follow: CheckMenuItem,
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
    let quit = MenuItem::new("Quit Reprise", true, None);
    menu.append_items(&[
        &open,
        &PredefinedMenuItem::separator(),
        &submenu,
        &follow,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;
    Ok((menu, Menus { open, follow, quit, profiles, built_from: (entries, active) }))
}

fn tooltip(runtime: &Handle) -> String {
    let live = runtime.live();
    let state =
        if live.connection == "connected" { "controller connected" } else { "looking for the controller" };
    format!("Reprise: {} ({state})", live.profile_name)
}

pub fn run(port: u16, store: Arc<Store>, runtime: Handle) -> Result<()> {
    let (menu, mut menus) = build(&store, &runtime)?;
    let tray: TrayIcon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(tooltip(&runtime))
        .with_icon(icon())
        .build()?;
    let mut checked = Instant::now();

    loop {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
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
            } else if event.id == menus.follow.id() {
                let mut settings = store.settings();
                settings.follow_apps = menus.follow.is_checked();
                if store.save_settings(&settings).is_ok() {
                    runtime.send(Command::Settings(settings));
                }
            } else if let Some((_, file)) = menus.profiles.iter().find(|(item, _)| event.id == *item.id()) {
                if let Ok(profile) = store.load(file) {
                    let mut settings = store.settings();
                    settings.active = Some(file.clone());
                    let _ = store.save_settings(&settings);
                    runtime.send(Command::Apply { file: file.clone(), profile });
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
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}
