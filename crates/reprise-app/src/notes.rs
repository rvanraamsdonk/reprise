//! Things about this computer the user should know, shown in Settings.

/// The Core reports itself as a USB mouse as well. macOS can be set to
/// switch the built-in trackpad off whenever a USB mouse is plugged in.
#[cfg(target_os = "macos")]
fn trackpad_note() -> Option<String> {
    let on = ["com.apple.AppleMultitouchTrackpad", "com.apple.driver.AppleBluetoothMultitouch.trackpad"]
        .iter()
        .any(|domain| {
            std::process::Command::new("defaults")
                .args(["read", domain, "USBMouseStopsTrackpad"])
                .output()
                .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "1")
        });
    on.then(|| {
        "This Mac ignores its trackpad while a USB mouse is plugged in, and the Core counts as one. \
         To keep the trackpad, turn off \"Ignore built-in trackpad when mouse or wireless trackpad \
         is present\" in System Settings, Accessibility, Pointer Control."
            .to_owned()
    })
}

#[cfg(not(target_os = "macos"))]
fn trackpad_note() -> Option<String> {
    None
}

pub fn all() -> Vec<String> {
    trackpad_note().into_iter().collect()
}
