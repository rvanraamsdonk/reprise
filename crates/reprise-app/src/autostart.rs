//! Starting Reprise when the user signs in: the Run key on Windows, a
//! LaunchAgent on macOS.

use anyhow::Result;

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Adds or removes Reprise from the programs Windows starts at sign-in.
#[cfg(windows)]
pub fn set(enabled: bool) -> Result<()> {
    use anyhow::{bail, Context};
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut command = Command::new("reg");
    command.creation_flags(CREATE_NO_WINDOW);
    if enabled {
        let exe = std::env::current_exe().context("cannot find Reprise's own program file")?;
        let value = format!("\"{}\" --hidden", exe.display());
        command.args(["add", RUN_KEY, "/v", "Reprise", "/t", "REG_SZ", "/d", &value, "/f"]);
    } else {
        command.args(["delete", RUN_KEY, "/v", "Reprise", "/f"]);
    }
    let status = command.status().context("cannot run reg.exe")?;
    // Deleting a value that is not there fails; that is the wanted state.
    if enabled && !status.success() {
        bail!("cannot add Reprise to the programs started at sign-in");
    }
    Ok(())
}

/// The LaunchAgent that starts Reprise at login on macOS.
#[cfg(target_os = "macos")]
fn launch_agent() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(|h| std::path::PathBuf::from(h).join("Library/LaunchAgents/nl.contenu.reprise.plist"))
}

/// Adds or removes the LaunchAgent that starts Reprise at login.
#[cfg(target_os = "macos")]
pub fn set(enabled: bool) -> Result<()> {
    use anyhow::Context;
    let path = launch_agent().context("cannot find the home folder")?;
    if !enabled {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    let exe = std::env::current_exe().context("cannot find Reprise's own program file")?;
    let exe = exe.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>nl.contenu.reprise</string>
  <key>ProgramArguments</key><array><string>{exe}</string><string>--hidden</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    std::fs::write(&path, plist).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn set(_enabled: bool) -> Result<()> {
    Ok(())
}

/// Whether Windows starts Reprise at sign-in now; `None` when that cannot
/// be told. The installer sets this too, so the registry is the truth.
#[cfg(windows)]
pub fn enabled() -> Option<bool> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["query", RUN_KEY, "/v", "Reprise"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    Some(status.success())
}

#[cfg(target_os = "macos")]
pub fn enabled() -> Option<bool> {
    launch_agent().map(|path| path.exists())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn enabled() -> Option<bool> {
    None
}
