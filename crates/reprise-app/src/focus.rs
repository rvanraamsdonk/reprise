//! Which program is in front, for switching profiles with it.

/// File name of the program owning the foreground window, such as
/// "Cubase14.exe". `None` where this is not supported or nothing is in front.
#[cfg(windows)]
pub fn foreground_program() -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buffer[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_owned)
    }
}

/// Name of the program in front on macOS, such as "Cubase 14".
#[cfg(target_os = "macos")]
pub fn foreground_program() -> Option<String> {
    use objc2_app_kit::NSWorkspace;
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let from_file = app.executableURL().and_then(|url| url.lastPathComponent()).map(|name| name.to_string());
    from_file.or_else(|| app.localizedName().map(|name| name.to_string()))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn foreground_program() -> Option<String> {
    None
}

/// Programs that host Reprise's own window: bringing them up never switches.
pub fn is_own_window(program: &str) -> bool {
    let p = program.to_lowercase();
    p.starts_with("reprise")
        || ["msedge.exe", "explorer.exe", "google chrome", "microsoft edge", "safari", "finder"]
            .contains(&p.as_str())
}

fn stem(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let name = name.rsplit(['\\', '/']).next().unwrap_or(&name).to_owned();
    name.strip_suffix(".exe").map(str::to_owned).unwrap_or(name)
}

/// The profile file whose program list names `program`. Names compare
/// without case and without ".exe"; a name ending in `*` matches any
/// program starting with it, so "Cubase*" covers every Cubase version.
pub fn pick(profiles: &[(String, Vec<String>)], program: &str) -> Option<String> {
    let program = stem(program);
    profiles.iter().find_map(|(file, apps)| {
        apps.iter()
            .any(|app| {
                let app = stem(app);
                match app.strip_suffix('*') {
                    Some(prefix) => program.starts_with(prefix),
                    None => program == app,
                }
            })
            .then(|| file.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_match_without_case_path_or_extension() {
        let profiles = vec![
            ("cubase.json".to_owned(), vec!["Cubase*".to_owned()]),
            ("dorico.json".to_owned(), vec!["C:\\Program Files\\Dorico5.exe".to_owned()]),
        ];
        assert_eq!(pick(&profiles, "Cubase14.exe").as_deref(), Some("cubase.json"));
        assert_eq!(pick(&profiles, "DORICO5.EXE").as_deref(), Some("dorico.json"));
        assert_eq!(pick(&profiles, "notepad.exe"), None);
    }

    #[test]
    fn own_window_never_switches() {
        assert!(is_own_window("reprise-app.exe"));
        assert!(!is_own_window("Cubase14.exe"));
    }
}
