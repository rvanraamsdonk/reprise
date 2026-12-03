//! `reprise-app`: runs Reprise in the background with a tray icon and serves
//! the configuration window.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;

use anyhow::{Context, Result};
use reprise_app::runtime::{self, Handle};
use reprise_app::server::{self, App};
use reprise_app::store::Store;

#[cfg(windows)]
mod tray;

struct Args {
    hidden: bool,
    demo: bool,
    port: u16,
}

fn parse_args() -> Result<Args> {
    let mut args = Args { hidden: false, demo: false, port: server::DEFAULT_PORT };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--hidden" => args.hidden = true,
            "--demo" => args.demo = true,
            "--port" => {
                args.port =
                    it.next().context("--port needs a number")?.parse().context("--port needs a number")?
            }
            "-h" | "--help" => {
                println!("reprise-app [--hidden] [--demo] [--port N]\n\nRuns Reprise with its tray icon and configuration window.");
                std::process::exit(0);
            }
            other => anyhow::bail!("unknown argument {other}"),
        }
    }
    Ok(args)
}

fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/")
}

/// Opens the configuration window: an Edge app window on Windows, the
/// default browser elsewhere.
pub fn open_window(port: u16) {
    let url = url(port);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Its own Edge profile: no zoom or window size remembered from elsewhere.
        let profile =
            std::env::var("LOCALAPPDATA").map(|d| format!("{d}\\Reprise\\window")).unwrap_or_default();
        let mut args = vec!["/C".to_owned(), "start".into(), String::new(), "msedge".into()];
        args.push(format!("--app={url}"));
        args.push("--window-size=860,470".into());
        if !profile.is_empty() {
            args.push(format!("--user-data-dir={profile}"));
            args.push("--no-first-run".into());
        }
        let edge = Command::new("cmd").args(&args).creation_flags(CREATE_NO_WINDOW).status();
        if !edge.is_ok_and(|s| s.success()) {
            let _ =
                Command::new("cmd").args(["/C", "start", "", &url]).creation_flags(CREATE_NO_WINDOW).status();
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&url).status();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&url).status();
    }
}

fn report(error: &anyhow::Error) {
    let text = format!("{error:#}");
    eprintln!("Reprise: {text}");
    #[cfg(windows)]
    tray::message_box(&text);
}

fn main() {
    if let Err(error) = run() {
        report(&error);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args = parse_args()?;
    let store = Arc::new(Store::open()?);
    let server = match server::bind(args.port) {
        Ok(server) => server,
        Err(_) => {
            // Reprise is already running: bring its window up instead.
            if !args.hidden {
                open_window(args.port);
            }
            return Ok(());
        }
    };
    let runtime: Handle = runtime::start(store.clone(), args.demo)?;
    let app = App { store: store.clone(), runtime: runtime.clone(), port: args.port };
    std::thread::Builder::new().name("reprise-http".into()).spawn(move || server::serve(server, app))?;
    println!("Reprise is running at {}", url(args.port));
    if !args.hidden {
        open_window(args.port);
    }

    #[cfg(windows)]
    {
        tray::run(args.port, store, runtime)
    }
    #[cfg(not(windows))]
    {
        let _ = (store, runtime);
        loop {
            std::thread::park();
        }
    }
}
