// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::frame::Multi;
pub use crate::output_types::*;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    io::{ErrorKind, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::{
    Storage::FileSystem::*,
    System::Com::CoTaskMemFree,
    UI::{Input::KeyboardAndMouse::*, Shell::*},
};
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
fn known(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    unsafe {
        let mut p = std::ptr::null_mut();
        if SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p) < 0 {
            return None;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1
        }
        let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(p, n)));
        CoTaskMemFree(p.cast());
        Some(path)
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum CopyMode {
    #[default]
    Off,
    Files,
    Paths,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum TextSmoothing {
    #[default]
    Grayscale,
    System,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum TimeSeparator {
    #[default]
    Dash,
    Colon,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum WindowFraming {
    #[default]
    Window,
    Client,
    VisibleDesktop,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum Transparency {
    #[default]
    Auto,
    On,
    Off,
}
impl Transparency {
    pub fn include_alpha(self, content: crate::frame::Alpha) -> bool {
        match self {
            Self::Auto => content != crate::frame::Alpha::Opaque,
            Self::On => true,
            Self::Off => false,
        }
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    System,
    English,
    Swedish,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayOptions {
    pub magnifier: bool,
    pub zoom: u8,
    pub grid: bool,
    pub coordinates: bool,
}
impl Default for OverlayOptions {
    fn default() -> Self {
        Self {
            magnifier: true,
            zoom: 8,
            grid: true,
            coordinates: true,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Destination {
    pub name: String,
    pub folder: PathBuf,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Preset {
    Exact,
    #[default]
    OriginalAndClipboard,
    Custom,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Task {
    Delay,
    Cursor,
    Encode,
    Verify,
    ClipboardImage,
    ConfirmDestination,
    Deliver,
    CopyFiles,
    CopyPaths,
    OpenFile,
    OpenFolder,
    Notify,
}
impl Task {
    pub fn phase(self) -> u8 {
        match self {
            Self::Delay | Self::Cursor => 0,
            Self::Encode | Self::Verify | Self::ClipboardImage => 1,
            Self::ConfirmDestination | Self::Deliver => 2,
            _ => 3,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub preset: Preset,
    pub destination: String,
    pub tasks: Vec<Task>,
    pub delay_ms: u32,
    pub include_cursor: bool,
    pub outputs: Vec<FileOutput>,
    pub clipboard_losses: Vec<Loss>,
}
impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Default".into(),
            preset: Preset::OriginalAndClipboard,
            destination: String::new(),
            tasks: vec![Task::Encode, Task::ClipboardImage, Task::Deliver],
            delay_ms: 1000,
            include_cursor: true,
            outputs: vec![FileOutput::default()],
            clipboard_losses: Vec::new(),
        }
    }
}
impl Profile {
    pub fn is_default(&self) -> bool {
        self.name.eq_ignore_ascii_case("Default")
    }

    // Remembered conversion consent is runtime state. It does not change
    // the built-in workflow's outputs or task sequence.
    fn has_default_definition(&self) -> bool {
        let builtin = Self {
            clipboard_losses: self.clipboard_losses.clone(),
            ..Self::default()
        };
        *self == builtin
    }

    fn validate(&self) -> Result<()> {
        use Task::*;
        let mut seen = std::collections::HashSet::new();
        let mut phase = 0;
        for &task in &self.tasks {
            ensure!(
                task.phase() >= phase,
                "Tasks must follow the capture and delivery stages"
            );
            phase = task.phase();
            ensure!(seen.insert(task), "A task is listed more than once");
            if matches!(task, Verify | Deliver) {
                ensure!(
                    seen.contains(&Encode),
                    "Generating outputs must precede verification and delivery"
                );
            }
            if matches!(task, CopyFiles | CopyPaths | OpenFile | OpenFolder | Notify) {
                ensure!(
                    seen.contains(&Deliver),
                    "This task needs a successful file delivery"
                );
            }
            if task == ConfirmDestination {
                ensure!(
                    !seen.contains(&Deliver) && self.tasks.contains(&Deliver),
                    "Destination confirmation must precede delivery"
                );
            }
        }
        let custom = self.preset == Preset::Custom;
        if custom {
            unique_names(self.outputs.iter().map(|o| o.name.as_str()))?;
            for output in &self.outputs {
                output.validate()?;
            }
        }
        let files = !custom || self.outputs.iter().any(|o| o.target == OutputTarget::File);
        let encoded_clip = custom
            && self
                .outputs
                .iter()
                .any(|o| o.target == OutputTarget::EncodedClipboard);
        ensure!(
            !seen.contains(&Deliver) || files,
            "Delivery requires a file output"
        );
        ensure!(
            seen.contains(&Deliver)
                || seen.contains(&ClipboardImage)
                || (encoded_clip && seen.contains(&Encode)),
            "Choose at least one file or clipboard output"
        );
        Ok(())
    }
}
fn unique_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for name in names {
        ensure!(
            !name.trim().is_empty() && name.trim() == name,
            "Enter a name without leading or trailing spaces"
        );
        ensure!(seen.insert(name.to_lowercase()), "Names must be unique");
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub auto_update: bool,
    pub update_interval: zeuxis_distribution::Interval,
    pub window_framing: WindowFraming,
    pub transparency: Transparency,
    pub folder: PathBuf,
    pub multi: Multi,
    pub clipboard: CopyMode,
    pub exr: bool,
    pub keys: [String; 5],
    pub theme: Theme,
    pub text_smoothing: TextSmoothing,
    pub show_save_preview: bool,
    pub language: Language,
    pub overlay: OverlayOptions,
    pub filename: String,
    pub time_separator: TimeSeparator,
    pub destinations: Vec<Destination>,
    pub profiles: Vec<Profile>,
    pub bindings: [String; 5],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_update: true,
            update_interval: Default::default(),
            window_framing: WindowFraming::default(),
            transparency: Transparency::default(),
            theme: Theme::System,
            text_smoothing: TextSmoothing::Grayscale,
            show_save_preview: true,
            language: Language::System,
            overlay: OverlayOptions::default(),
            filename: crate::filename::DEFAULT.into(),
            time_separator: TimeSeparator::Dash,
            destinations: Vec::new(),
            profiles: vec![Profile::default()],
            bindings: std::array::from_fn(|_| "Default".into()),
            folder: known(&FOLDERID_Pictures)
                .unwrap_or_else(|| {
                    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                        .join("Pictures")
                })
                .join("Zeuxis"),
            multi: Multi::default(),
            clipboard: CopyMode::Off,
            exr: false,
            keys: [
                "Ctrl+Shift+F5",
                "Ctrl+Shift+F6",
                "Ctrl+Shift+F7",
                "Ctrl+Shift+F8",
                "Ctrl+Shift+F9",
            ]
            .map(String::from),
        }
    }
}
// Store layout-independent virtual-key names. OEM keys are displayed using
// the active Windows keyboard layout, so the labels match the user's keys.
const SPECIAL_KEYS: &[(u16, &str)] = &[
    (VK_SNAPSHOT, "PrintScreen"),
    (VK_BACK, "Backspace"),
    (VK_TAB, "Tab"),
    (VK_RETURN, "Enter"),
    (VK_SPACE, "Space"),
    (VK_PRIOR, "PageUp"),
    (VK_NEXT, "PageDown"),
    (VK_END, "End"),
    (VK_HOME, "Home"),
    (VK_LEFT, "Left"),
    (VK_UP, "Up"),
    (VK_RIGHT, "Right"),
    (VK_DOWN, "Down"),
    (VK_INSERT, "Insert"),
    (VK_DELETE, "Delete"),
    (VK_PAUSE, "Pause"),
    (VK_SCROLL, "ScrollLock"),
    (VK_CAPITAL, "CapsLock"),
    (VK_NUMLOCK, "NumLock"),
    (VK_APPS, "Menu"),
    (VK_MULTIPLY, "NumpadMultiply"),
    (VK_ADD, "NumpadAdd"),
    (VK_SUBTRACT, "NumpadSubtract"),
    (VK_DECIMAL, "NumpadDecimal"),
    (VK_DIVIDE, "NumpadDivide"),
    (VK_SEPARATOR, "NumpadSeparator"),
    (VK_OEM_1, "OEM1"),
    (VK_OEM_PLUS, "OEMPlus"),
    (VK_OEM_COMMA, "OEMComma"),
    (VK_OEM_MINUS, "OEMMinus"),
    (VK_OEM_PERIOD, "OEMPeriod"),
    (VK_OEM_2, "OEM2"),
    (VK_OEM_3, "OEM3"),
    (VK_OEM_4, "OEM4"),
    (VK_OEM_5, "OEM5"),
    (VK_OEM_6, "OEM6"),
    (VK_OEM_7, "OEM7"),
    (VK_OEM_8, "OEM8"),
    (VK_OEM_102, "OEM102"),
];
pub fn key_name(vk: u32) -> Option<String> {
    if (0x30..=0x39).contains(&vk) || (0x41..=0x5a).contains(&vk) {
        return char::from_u32(vk).map(|c| c.to_string());
    }
    if (u32::from(VK_F1)..=u32::from(VK_F24)).contains(&vk) {
        return Some(format!("F{}", vk - u32::from(VK_F1) + 1));
    }
    if (u32::from(VK_NUMPAD0)..=u32::from(VK_NUMPAD9)).contains(&vk) {
        return Some(format!("Numpad{}", vk - u32::from(VK_NUMPAD0)));
    }
    SPECIAL_KEYS
        .iter()
        .find(|(k, _)| u32::from(*k) == vk)
        .map(|(_, s)| (*s).to_string())
}
fn parse_key_name(token: &str) -> Option<u32> {
    if token.len() == 1 && token.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(u32::from(token.as_bytes()[0].to_ascii_uppercase()));
    }
    if let Some(n) = token
        .strip_prefix('F')
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return Some(u32::from(VK_F1) + n - 1);
    }
    if let Some(n) = token
        .strip_prefix("NUMPAD")
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| *n < 10)
    {
        return Some(u32::from(VK_NUMPAD0) + n);
    }
    SPECIAL_KEYS
        .iter()
        .find(|(_, s)| s.eq_ignore_ascii_case(token))
        .map(|(vk, _)| u32::from(*vk))
}
pub fn display_chord(chord: &str) -> String {
    chord
        .split('+')
        .map(|part| {
            let upper = part.to_ascii_uppercase();
            if !(upper.starts_with("OEM") || upper.starts_with("NUMPAD")) {
                return part.to_string();
            }
            if let Some(vk) = parse_key_name(&upper) {
                let scan = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC_EX) };
                let bits = ((scan & 255) << 16) | if scan & 0xff00 != 0 { 1 << 24 } else { 0 };
                let mut buf = [0u16; 64];
                let len =
                    unsafe { GetKeyNameTextW(bits as i32, buf.as_mut_ptr(), buf.len() as i32) };
                if len > 0 {
                    let label = String::from_utf16_lossy(&buf[..len as usize]);
                    return if label == "+" { "[+]".into() } else { label };
                }
            }
            part.to_string()
        })
        .collect::<Vec<_>>()
        .join("+")
}
pub fn key(s: &str) -> Result<Option<(u32, u32)>> {
    if s.trim().is_empty() {
        return Ok(None);
    }
    let mut mods = 0;
    let mut vk = None;
    for token in s.split('+').map(|t| t.trim().to_ascii_uppercase()) {
        let modifier = match token.as_str() {
            "CTRL" => MOD_CONTROL,
            "ALT" => MOD_ALT,
            "SHIFT" => MOD_SHIFT,
            "WIN" => MOD_WIN,
            _ => 0,
        };
        if modifier != 0 {
            ensure!(mods & modifier == 0, "Repeated modifier in {s}");
            mods |= modifier;
            continue;
        }
        let value = parse_key_name(&token).context("Unsupported shortcut key")?;
        ensure!(vk.replace(value).is_none(), "Specify one key in {s}");
    }
    let vk = vk.context("A shortcut needs a key")?;
    ensure!(
        vk != u32::from(VK_F12),
        "Windows reserves F12 for debuggers. Choose another shortcut."
    );
    ensure!(
        !(mods == MOD_ALT && vk == u32::from(VK_TAB)
            || mods == MOD_WIN && vk == u32::from(b'L')
            || mods == (MOD_CONTROL | MOD_ALT) && vk == u32::from(VK_DELETE)),
        "Windows reserves this shortcut."
    );
    Ok(Some((mods | MOD_NOREPEAT, vk)))
}
impl Settings {
    pub(crate) fn path() -> Result<PathBuf> {
        if let Some(dir) = std::env::var_os("ZEUXIS_SETTINGS_DIR") {
            return Ok(PathBuf::from(dir).join("settings.json"));
        }
        Ok(known(&FOLDERID_RoamingAppData)
            .context("Cannot locate roaming AppData")?
            .join("Zeuxis/settings.json"))
    }
    pub(crate) fn local_dir() -> Result<PathBuf> {
        if let Some(dir) = std::env::var_os("ZEUXIS_SETTINGS_DIR") {
            return Ok(dir.into());
        }
        Ok(known(&FOLDERID_LocalAppData)
            .context("Cannot locate LocalAppData")?
            .join("Zeuxis"))
    }
    fn migrate() -> Result<()> {
        if std::env::var_os("ZEUXIS_SETTINGS_DIR").is_some() {
            return Ok(());
        }
        let dest = Self::path()?;
        if dest.try_exists()? {
            return Ok(());
        }
        migrate_settings(&Self::local_dir()?.join("settings.json"), &dest)
    }
    pub fn load() -> Result<Self> {
        Self::migrate()?;
        Self::read_current()
    }
    fn read_current() -> Result<Self> {
        match std::fs::read(Self::path()?) {
            Ok(b) => Self::decode(&b),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).context("Invalid Zeuxis settings.json")?;
        let legacy = value.get("profiles").is_none();
        let mut settings: Self =
            serde_json::from_value(value).context("Invalid Zeuxis settings.json")?;
        if legacy {
            let profile = &mut settings.profiles[0];
            profile.preset = Preset::Exact;
            profile.tasks = vec![Task::Encode, Task::Deliver];
            match settings.clipboard {
                CopyMode::Off => (),
                CopyMode::Files => profile.tasks.push(Task::CopyFiles),
                CopyMode::Paths => profile.tasks.push(Task::CopyPaths),
            }
        }
        // Older versions allowed the Default profile to be renamed, edited
        // or removed. Retain those workflows and their shortcut assignments.
        let builtin = settings.profiles.iter().position(Profile::is_default);
        if let Some(i) = builtin
            && !settings.profiles[i].has_default_definition()
        {
            let name = (1..)
                .map(|n| {
                    if n == 1 {
                        "Custom".to_owned()
                    } else {
                        format!("Custom {n}")
                    }
                })
                .find(|name| {
                    settings
                        .profiles
                        .iter()
                        .all(|p| !name.eq_ignore_ascii_case(&p.name))
                })
                .expect("available profile name");
            let old = std::mem::replace(&mut settings.profiles[i].name, name.clone());
            for binding in &mut settings.bindings {
                if *binding == old {
                    binding.clone_from(&name);
                }
            }
        }
        if !settings.profiles.iter().any(Profile::is_default) {
            settings.profiles.insert(0, Profile::default());
        }
        settings.validate()?;
        Ok(settings)
    }
    pub fn profile(&self, name: &str) -> Result<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.name == name)
            .context("Unknown workflow profile")
    }
    pub fn update(change: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        Self::migrate()?;
        let path = Self::path()?;
        std::fs::create_dir_all(path.parent().context("Missing settings directory")?)?;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        let mut current = Self::read_current()?;
        change(&mut current)?;
        current.validate()?;
        publish(&path, &serde_json::to_vec_pretty(&current)?, true)?;
        Ok(current)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.profiles.iter().any(Profile::has_default_definition),
            "The default workflow is read-only"
        );
        ensure!(
            self.folder.is_absolute(),
            "Select an absolute output folder"
        );
        ensure!(
            (2..=32).contains(&self.overlay.zoom),
            "Magnifier zoom must be between 2 and 32"
        );
        crate::filename::validate(&self.filename)?;
        unique_names(self.profiles.iter().map(|p| p.name.as_str()))?;
        unique_names(self.destinations.iter().map(|d| d.name.as_str()))?;
        for dest in &self.destinations {
            ensure!(
                dest.folder.is_absolute(),
                "Select an absolute destination folder"
            );
        }
        for profile in &self.profiles {
            profile.validate()?;
            ensure!(
                profile.destination.is_empty()
                    || self
                        .destinations
                        .iter()
                        .any(|d| d.name == profile.destination),
                "Select an existing destination"
            );
        }
        for name in &self.bindings {
            self.profile(name)?;
        }
        let mut seen = std::collections::HashSet::new();
        for value in &self.keys {
            if let Some(k) = key(value)? {
                ensure!(seen.insert(k), "Shortcut {value} is assigned twice")
            }
        }
        Ok(())
    }
}
fn migrate_settings(old: &Path, dest: &Path) -> Result<()> {
    if !old.try_exists()? {
        return Ok(());
    }
    std::fs::create_dir_all(dest.parent().context("Missing settings directory")?)?;
    let lock = |path: &Path| -> Result<std::fs::File> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        f.lock()?;
        Ok(f)
    };
    let _old = lock(old)?;
    let _new = lock(dest)?;
    if dest.try_exists()? || !old.try_exists()? {
        return Ok(());
    }
    let bytes = std::fs::read(old)?;
    Settings::decode(&bytes)?;
    publish(dest, &bytes, false)?;
    ensure!(
        std::fs::read(dest)? == bytes,
        "Could not verify migrated settings"
    );
    std::fs::remove_file(old)?;
    Ok(())
}

pub fn unique() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!(
        "{ms}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}
pub fn publish(path: &Path, data: &[u8], replace: bool) -> Result<()> {
    let dir = path.parent().context("Missing output directory")?;
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!(".zeuxis-{}.tmp", unique()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        let flags = MOVEFILE_WRITE_THROUGH
            | if replace {
                MOVEFILE_REPLACE_EXISTING
            } else {
                0
            };
        ensure!(
            unsafe { MoveFileExW(wide(&temp).as_ptr(), wide(path).as_ptr(), flags) } != 0,
            "Publishing {} failed: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roaming_migration_preserves_original_bytes_and_local_counter() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let local = temp.path().join("Local");
        std::fs::create_dir(&local)?;
        let old = local.join("settings.json");
        let dest = temp.path().join("Roaming/settings.json");
        let counter = local.join("capture-counter");
        std::fs::write(&counter, "137")?;
        let bytes = serde_json::to_vec(&Settings::default())?;
        std::fs::write(&old, &bytes)?;
        std::thread::scope(|scope| {
            let first = scope.spawn(|| migrate_settings(&old, &dest));
            migrate_settings(&old, &dest)?;
            first.join().unwrap()
        })?;
        assert_eq!(std::fs::read(&dest)?, bytes);
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(counter)?, "137");
        std::fs::write(&old, b"malformed")?;
        migrate_settings(&old, &dest)?;
        assert_eq!(std::fs::read(&dest)?, bytes);
        std::fs::remove_file(&dest)?;
        assert!(migrate_settings(&old, &dest).is_err());
        assert!(old.exists());
        assert!(!dest.exists());
        Ok(())
    }
    #[test]
    fn recorder_names_round_trip_to_virtual_keys() {
        for vk in (0..256).filter(|v| *v != u32::from(VK_F12)) {
            if let Some(name) = key_name(vk) {
                assert_eq!(
                    key(&format!("Ctrl+{name}")).unwrap(),
                    Some((MOD_CONTROL | MOD_NOREPEAT, vk))
                );
            }
        }
        assert_eq!(
            key("Ctrl+OEMPlus").unwrap(),
            Some((MOD_CONTROL | MOD_NOREPEAT, u32::from(VK_OEM_PLUS)))
        );
        for reserved in ["F12", "Alt+Tab", "Win+L", "Ctrl+Alt+Delete", "Escape"] {
            assert!(key(reserved).is_err());
        }
    }
    #[test]
    fn legacy_settings_preserve_copy_mode_and_shortcuts() {
        let keys = ["", "", "", "Ctrl+Shift+W", ""];
        for (mode, expected) in [
            ("Files", Some(Task::CopyFiles)),
            ("Paths", Some(Task::CopyPaths)),
            ("Off", None),
        ] {
            let bytes=serde_json::to_vec(&serde_json::json!({"folder":r"C:\Captures","keys":keys,"multi":"AlwaysOne","exr":true,"clipboard":mode})).unwrap();
            let s = Settings::decode(&bytes).unwrap();
            assert_eq!(s.transparency, Transparency::Auto);
            assert_eq!(s.window_framing, WindowFraming::Window);
            assert!(s.show_save_preview);
            assert_eq!(s.text_smoothing, TextSmoothing::Grayscale);
            assert_eq!(s.time_separator, TimeSeparator::Dash);
            assert_eq!(s.folder, PathBuf::from(r"C:\Captures"));
            assert!(s.exr);
            assert_eq!(s.multi, Multi::AlwaysOne);
            assert_eq!(s.keys, keys);
            let p = s.profile(&s.bindings[0]).unwrap();
            assert_eq!(p.preset, Preset::Exact);
            assert!(!p.tasks.contains(&Task::ClipboardImage));
            assert_eq!(p.tasks.get(2).copied(), expected);
            assert_eq!(
                Settings::decode(&serde_json::to_vec(&s).unwrap()).unwrap(),
                s
            );
        }
        assert_eq!(
            Settings::default().profiles[0].preset,
            Preset::OriginalAndClipboard
        );
    }
    #[test]
    fn workflows_validate_dependencies_and_bindings() {
        let mut settings = Settings::default();
        settings.validate().unwrap();
        settings.profiles.push(Profile {
            name: "Studio".into(),
            ..Default::default()
        });
        settings.profiles[1].tasks = vec![Task::CopyPaths, Task::Encode, Task::Deliver];
        assert!(settings.validate().is_err());
        settings.profiles[1].tasks = vec![Task::ClipboardImage];
        settings.validate().unwrap();
        settings.bindings[0] = "Missing".into();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn customized_builtin_migrates_once_and_keeps_its_bindings() -> Result<()> {
        let mut old = Settings::default();
        old.profiles[0].include_cursor = false;
        old.profiles.push(Profile {
            name: "custom".into(),
            ..Default::default()
        });
        old.bindings[4] = "custom".into();
        assert!(old.validate().is_err());
        let upgraded = Settings::decode(&serde_json::to_vec(&old)?)?;
        assert_eq!(upgraded.profiles[0], Profile::default());
        assert_eq!(
            upgraded.bindings,
            ["Custom 2", "Custom 2", "Custom 2", "Custom 2", "custom"]
        );
        assert!(!upgraded.profile("Custom 2")?.include_cursor);
        assert_eq!(Settings::decode(&serde_json::to_vec(&upgraded)?)?, upgraded);

        let mut remembered = Settings::default();
        remembered.profiles[0].clipboard_losses = vec![Loss::ToneMap, Loss::Depth];
        assert_eq!(
            Settings::decode(&serde_json::to_vec(&remembered)?)?,
            remembered
        );
        let mut renamed = remembered;
        renamed.profiles[0].name = "Mine".into();
        renamed.bindings.fill("Mine".into());
        let restored = Settings::decode(&serde_json::to_vec(&renamed)?)?;
        assert_eq!(restored.profiles[0], Profile::default());
        assert_eq!(restored.bindings, renamed.bindings);
        assert_eq!(restored.profiles[1], renamed.profiles[0]);
        Ok(())
    }
}
