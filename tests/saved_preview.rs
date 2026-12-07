// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! An interactive one-shot capture with an isolated file-only profile.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn preview(name: &str) -> HWND {
    unsafe {
        let mut h = null_mut();
        let class = wide("Zeuxis.SavedPreview");
        loop {
            h = FindWindowExW(null_mut(), h, class.as_ptr(), null());
            if h.is_null() {
                return h;
            }
            let mut text = [0; 512];
            let len = GetWindowTextW(h, text.as_mut_ptr(), text.len() as _);
            if IsWindowVisible(h) != 0
                && String::from_utf16_lossy(&text[..len as usize]).contains(name)
            {
                return h;
            }
        }
    }
}
fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn configure(scratch: &Path, prefix: &str, enabled: bool) {
    fs::write(
        scratch.join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "folder": scratch.join("files"), "filename":prefix, "language":"English",
            "show_save_preview":enabled, "clipboard":"Off"
        }))
        .unwrap(),
    )
    .unwrap();
}
fn capture(scratch: &Path, no_dialog: bool) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_zeuxis"));
    cmd.env("ZEUXIS_SETTINGS_DIR", scratch)
        .args(["capture", "screen", "--verify"]);
    if no_dialog {
        cmd.arg("--no-dialog");
    }
    let out = cmd.output().unwrap();
    println!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "creates three temporary screenshots and shows a non-activating save preview"]
fn saved_preview_follows_interactive_local_delivery() {
    let prefix = format!("zeuxis-save-preview-{}", std::process::id());
    let scratch = std::env::temp_dir().join(format!(
        "{prefix}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&scratch).unwrap();
    let scratch = Scratch(scratch);
    configure(&scratch.0, &prefix, true);
    capture(&scratch.0, false);
    wait_for("preview to open", || !preview(&prefix).is_null());
    let h = preview(&prefix);
    unsafe {
        assert_ne!(
            GetForegroundWindow(),
            h,
            "save must leave foreground selection alone"
        );
        let mut affinity = 0;
        assert_ne!(GetWindowDisplayAffinity(h, &mut affinity), 0);
        assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE);
        let mut bounds = RECT::default();
        GetWindowRect(h, &mut bounds);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        assert_ne!(
            GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut info),
            0
        );
        assert!(
            info.rcWork.left <= bounds.left
                && info.rcWork.top <= bounds.top
                && info.rcWork.right >= bounds.right
                && info.rcWork.bottom >= bounds.bottom
        );
        for id in 1..=3 {
            assert!(!GetDlgItem(h, id).is_null());
        }
        SendMessageW(GetDlgItem(h, 3), BM_CLICK, 0, 0);
    }
    wait_for("preview to close", || preview(&prefix).is_null());
    configure(&scratch.0, &prefix, false);
    capture(&scratch.0, false);
    configure(&scratch.0, &prefix, true);
    capture(&scratch.0, true);
    thread::sleep(Duration::from_millis(300));
    assert!(preview(&prefix).is_null());
    assert_eq!(fs::read_dir(scratch.0.join("files")).unwrap().count(), 3);
}
