// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use std::{
    fs,
    process::{Child, Command},
    time::{Duration, Instant},
};
struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn wait_for(label: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "Timed out: {label}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}
fn find(class: &str, pid: u32) -> HWND {
    unsafe {
        let mut hwnd = null_mut();
        loop {
            hwnd = FindWindowExW(null_mut(), hwnd, wide(class).as_ptr(), null());
            if hwnd.is_null() {
                return hwnd;
            }
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner == pid {
                return hwnd;
            }
        }
    }
}
#[test]
#[ignore = "drives focused, background and closed Settings update prompts on the interactive desktop"]
fn update_prompts_and_tray() -> Result<()> {
    if let Some(mode) = std::env::var_os("ZEUXIS_UI_UPDATE_FIXTURE") {
        let _apt = crate::capture::Apartment::new()?;
        return run_with_updates(mode != "closed", |h| {
            crate::updates::Updates::fixture(
                h,
                Settings::local_dir().unwrap().join("release-ready"),
            )
        });
    }
    for mode in ["closed", "focused", "minimized"] {
        let dir = tempfile::tempdir()?;
        let mut child = ChildGuard(
            Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "desktop::update_tests::update_prompts_and_tray",
                ])
                .env("ZEUXIS_UI_UPDATE_FIXTURE", mode)
                .env("ZEUXIS_SETTINGS_DIR", dir.path())
                .spawn()?,
        );
        let pid = child.0.id();
        let host_class = if mode == "closed" {
            HOST
        } else {
            "Zeuxis.SettingsHost"
        };
        wait_for("host", || !find(host_class, pid).is_null());
        let host = find(host_class, pid);
        unsafe {
            if mode != "closed" {
                wait_for("Settings", || !find(preferences::FORM, pid).is_null());
                let form = find(preferences::FORM, pid);
                if mode == "focused" {
                    SetForegroundWindow(form);
                    wait_for("focused Settings", || GetForegroundWindow() == form);
                } else {
                    ShowWindow(form, SW_MINIMIZE);
                    wait_for("minimized Settings", || IsIconic(form) != 0);
                }
            }
            fs::write(dir.path().join("release-ready"), [])?;
            wait_for("release announced", || {
                fs::read(dir.path().join("updates.json"))
                    .ok()
                    .and_then(|s| serde_json::from_slice::<serde_json::Value>(&s).ok())
                    .is_some_and(|v| v["announced"] == "9.1.0")
            });
            if mode != "focused" {
                assert!(find("#32770", pid).is_null());
                // The Windows shell sends this callback when the user activates the banner.
                PostMessageW(host, CALLBACK, 1, NIN_BALLOONUSERCLICK as isize);
            }
            wait_for("update confirmation", || {
                !GetDlgItem(find("#32770", pid), 100).is_null()
            });
            let dialog = find("#32770", pid);
            if mode == "focused" {
                assert_eq!(GetWindow(dialog, GW_OWNER), find(preferences::FORM, pid));
            }
            assert!(!GetDlgItem(dialog, 100).is_null());
            SendMessageW(GetDlgItem(dialog, 2), BM_CLICK, 0, 0);
            wait_for("Cancel", || find("#32770", pid).is_null());
            PostMessageW(host, crate::updates::WAKE, 0, 0);
            PostMessageW(host, MENU, 0, 0);
            wait_for("tray menu", || !find("#32768", pid).is_null());
            let menu = SendMessageW(find("#32768", pid), MN_GETHMENU, 0, 0) as HMENU;
            assert!((0..GetMenuItemCount(menu)).any(|i| GetMenuItemID(menu, i) == UPDATE as u32));
            SendMessageW(host, WM_CANCELMODE, 0, 0);
            PostMessageW(host, EVENT, QUIT, 0);
            wait_for("exit", || child.0.try_wait().ok().flatten().is_some());
        }
    }
    Ok(())
}
