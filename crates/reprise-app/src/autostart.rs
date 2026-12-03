//! Starting Reprise when the user signs in.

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

#[cfg(not(windows))]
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

#[cfg(not(windows))]
pub fn enabled() -> Option<bool> {
    None
}
