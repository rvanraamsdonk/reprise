//! Where profiles and settings live on disk.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use reprise_core::profile::{Profile, DEFAULT_PROFILE_JSON};
use serde::{Deserialize, Serialize};

const SHAPED_PROFILE_JSON: &str = include_str!("../../../profiles/expression-shaped.json");

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub file: String,
    pub name: String,
    /// Programs this profile follows; see `Settings::follow_apps`.
    pub apps: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// File name of the profile in use.
    pub active: Option<String>,
    /// Switch profile when a program a profile names comes to the front.
    pub follow_apps: bool,
    /// What the Core's display shows: "labels" or "off".
    pub display: Option<String>,
    /// Turns the display image clockwise: 0, 90, 180 or 270 degrees.
    pub display_rotate: u16,
    /// MIDI port for the computer route; "Reprise" when not set.
    pub midi_port: Option<String>,
    /// Start Reprise, in the tray, when the user signs in to Windows.
    pub start_with_windows: bool,
}

impl Settings {
    /// The MIDI port for the computer route, "Reprise" when none is set.
    pub fn midi_port_name(&self) -> String {
        // The Core's own port is where the Core sends from. MIDI the computer
        // writes to it goes into the Core, never to a music program.
        self.midi_port
            .clone()
            .filter(|p| !p.trim().is_empty() && !is_core_port(p))
            .unwrap_or_else(|| "Reprise".into())
    }
}

pub struct Store {
    dir: PathBuf,
    /// Serialises changes to settings.json between the tray, the runtime
    /// and the web API.
    settings_lock: std::sync::Mutex<()>,
}

/// The folder Reprise keeps its files in. `REPRISE_HOME` overrides it.
pub fn home_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("REPRISE_HOME") {
        return Ok(PathBuf::from(dir));
    }
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    if cfg!(windows) {
        if let Some(appdata) = var("APPDATA") {
            return Ok(appdata.join("Reprise"));
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = var("HOME") {
            return Ok(home.join("Library").join("Application Support").join("Reprise"));
        }
    } else if let Some(config) = var("XDG_CONFIG_HOME") {
        return Ok(config.join("reprise"));
    } else if let Some(home) = var("HOME") {
        return Ok(home.join(".config").join("reprise"));
    }
    bail!("cannot work out where to keep Reprise's files")
}

/// A safe file name for a profile called `name`.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "profile".into()
    } else {
        out
    }
}

/// Refuses anything that is not a plain profile file name.
fn check_file_name(file: &str) -> Result<()> {
    let stem = file.strip_suffix(".json").unwrap_or("");
    let plain =
        !stem.is_empty() && stem.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !plain {
        bail!("\"{file}\" is not a profile file name");
    }
    Ok(())
}

impl Store {
    /// Opens the store in the user's Reprise folder.
    pub fn open() -> Result<Self> {
        Self::at(&home_dir()?)
    }

    /// Opens the store in `home`, creating it with the starter profiles when new.
    pub fn at(home: &Path) -> Result<Self> {
        let dir = home.to_path_buf();
        let profiles = dir.join("profiles");
        let fresh = !profiles.exists();
        fs::create_dir_all(&profiles).with_context(|| format!("cannot create {}", profiles.display()))?;
        let store = Store { dir, settings_lock: std::sync::Mutex::new(()) };
        if fresh {
            fs::write(profiles.join("cubase.json"), DEFAULT_PROFILE_JSON)?;
            fs::write(profiles.join("expression-shaped.json"), SHAPED_PROFILE_JSON)?;
        }
        Ok(store)
    }

    fn profiles_dir(&self) -> PathBuf {
        self.dir.join("profiles")
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn settings(&self) -> Settings {
        fs::read_to_string(self.settings_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let _guard = self.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.write_settings(settings)
    }

    fn write_settings(&self, settings: &Settings) -> Result<()> {
        fs::write(self.settings_path(), serde_json::to_string_pretty(settings)?)
            .context("cannot save settings")
    }

    /// Reads, changes and saves the settings in one step, so that two
    /// changes made at the same time cannot undo each other.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings> {
        let _guard = self.settings_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = self.settings();
        change(&mut settings);
        self.write_settings(&settings)?;
        Ok(settings)
    }

    /// Every readable profile, sorted by name.
    pub fn list(&self) -> Vec<Entry> {
        let mut entries: Vec<Entry> = fs::read_dir(self.profiles_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|item| {
                let file = item.file_name().to_string_lossy().into_owned();
                check_file_name(&file).ok()?;
                let profile = self.load(&file).ok()?;
                Some(Entry { file, name: profile.name, apps: profile.apps })
            })
            .collect();
        entries.sort_by_key(|e| e.name.to_lowercase());
        entries
    }

    pub fn load(&self, file: &str) -> Result<Profile> {
        check_file_name(file)?;
        Profile::load(&self.profiles_dir().join(file))
    }

    pub fn save(&self, file: &str, profile: &Profile) -> Result<()> {
        check_file_name(file)?;
        profile.validate()?;
        let path = self.profiles_dir().join(file);
        // Write beside the target and rename, so a crash cannot leave half a file.
        let temp = path.with_extension("json.tmp");
        fs::write(&temp, serde_json::to_string_pretty(profile)?)
            .with_context(|| format!("cannot write {}", temp.display()))?;
        fs::rename(&temp, &path).with_context(|| format!("cannot save {}", path.display()))
    }

    /// Saves `profile` under a new file name and returns that name.
    pub fn create(&self, profile: &Profile) -> Result<String> {
        let base = slug(&profile.name);
        let mut file = format!("{base}.json");
        let mut n = 2;
        while self.profiles_dir().join(&file).exists() {
            file = format!("{base}-{n}.json");
            n += 1;
        }
        self.save(&file, profile)?;
        Ok(file)
    }

    pub fn delete(&self, file: &str) -> Result<()> {
        check_file_name(file)?;
        fs::remove_file(self.profiles_dir().join(file)).with_context(|| format!("cannot delete {file}"))
    }

    /// The profile to start with: the remembered one, else the first, else
    /// the built-in one written back to disk.
    pub fn initial(&self) -> Result<(String, Profile)> {
        if let Some(file) = self.settings().active {
            if let Ok(profile) = self.load(&file) {
                return Ok((file, profile));
            }
        }
        if let Some(entry) = self.list().into_iter().next() {
            let profile = self.load(&entry.file)?;
            return Ok((entry.file, profile));
        }
        let profile = Profile::builtin();
        let file = self.create(&profile)?;
        Ok((file, profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reprise-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_new_store_has_the_starter_profiles() {
        let home = temp_home("seed");
        let store = Store::at(&home).unwrap();
        let names: Vec<String> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["Cubase".to_owned(), "Expression (shaped)".to_owned()]);
        let (file, profile) = store.initial().unwrap();
        assert_eq!(file, "cubase.json");
        assert_eq!(profile.name, "Cubase");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn create_picks_a_free_name_and_delete_removes_it() {
        let home = temp_home("create");
        let store = Store::at(&home).unwrap();
        let mut profile = Profile::builtin();
        profile.name = "My Strings!".into();
        assert_eq!(store.create(&profile).unwrap(), "my-strings.json");
        assert_eq!(store.create(&profile).unwrap(), "my-strings-2.json");
        store.delete("my-strings.json").unwrap();
        assert!(store.load("my-strings.json").is_err());
        assert!(store.load("my-strings-2.json").is_ok());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn file_names_cannot_leave_the_profiles_folder() {
        let home = temp_home("names");
        let store = Store::at(&home).unwrap();
        for bad in ["../settings.json", "a/b.json", "x.txt", ".json", "C:\\x.json", "UP.json"] {
            assert!(store.load(bad).is_err(), "{bad} was accepted");
            assert!(store.delete(bad).is_err(), "{bad} was accepted");
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let home = temp_home("settings");
        let store = Store::at(&home).unwrap();
        assert!(store.settings().active.is_none());
        store
            .save_settings(&Settings {
                active: Some("expression.json".into()),
                follow_apps: true,
                ..Settings::default()
            })
            .unwrap();
        assert_eq!(store.settings().active.as_deref(), Some("expression.json"));
        assert!(store.settings().follow_apps);
        fs::remove_dir_all(home).unwrap();
    }
}

/// Whether a MIDI port name is the Core's own port.
pub fn is_core_port(name: &str) -> bool {
    name.to_ascii_lowercase().contains("monogram")
}
