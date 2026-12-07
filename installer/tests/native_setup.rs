// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Exercise the shipped dialogs only in a clean user profile.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::Path,
    process::{Child, Command},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_registry::CURRENT_USER;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Controls::*, WindowsAndMessaging::*},
};
use zeuxis_distribution as dist;
const REG: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Zeuxis";
fn until(mut predicate: impl FnMut() -> bool) -> Result<()> {
    let start = Instant::now();
    while !predicate() {
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "Timed out waiting for setup"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
fn dialog(child: &mut Child) -> Result<HWND> {
    let class: Vec<_> = "#32770".encode_utf16().chain([0]).collect();
    let mut found = null_mut();
    until(|| unsafe {
        let mut h = null_mut();
        loop {
            h = FindWindowExW(null_mut(), h, class.as_ptr(), null());
            if h.is_null() {
                break;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == child.id() && !GetDlgItem(h, 11).is_null() {
                found = h;
                return true;
            }
        }
        false
    })?;
    Ok(found)
}
fn drive(path: &Path, remove: bool, both: bool, keep: bool, accept: bool) -> Result<()> {
    let mut cmd = Command::new(path);
    if remove {
        cmd.current_dir(path.parent().unwrap()).arg("--uninstall");
    }
    let mut child = cmd.spawn()?;
    let h = dialog(&mut child)?;
    unsafe {
        if remove {
            assert_eq!(IsDlgButtonChecked(h, 11), BST_CHECKED);
            if !keep {
                SendMessageW(GetDlgItem(h, 11), BM_CLICK, 0, 0);
            }
        } else {
            for id in [11, 12] {
                assert_eq!(IsDlgButtonChecked(h, id), BST_UNCHECKED);
                if both {
                    SendMessageW(GetDlgItem(h, id), BM_CLICK, 0, 0);
                }
            }
        }
        PostMessageW(
            h,
            WM_COMMAND,
            if accept { IDOK } else { IDCANCEL } as usize,
            0,
        );
    }
    until(|| child.try_wait().ok().flatten().is_some())?;
    ensure!(child.wait()?.success(), "Setup exited with an error");
    Ok(())
}

#[test]
#[ignore = "requires ZEUXIS_TEST_SETUP and a clean interactive standard-user install location"]
fn packaged_dialogs_install_and_uninstall() -> Result<()> {
    let setup = std::path::PathBuf::from(
        std::env::var_os("ZEUXIS_TEST_SETUP")
            .context("Set ZEUXIS_TEST_SETUP to the packaged installer")?,
    );
    let root = dist::install_dir()?;
    let links = dist::shortcuts()?;
    let local = dist::local_dir()?;
    let roaming = dist::roaming_dir()?;
    ensure!(
        !root.try_exists()?
            && !local.try_exists()?
            && !roaming.try_exists()?
            && links.iter().all(|p| !p.exists())
            && CURRENT_USER.open(REG).is_err(),
        "This test needs a clean profile"
    );
    drive(&setup, false, false, true, false)?;
    assert!(!root.exists());
    for keep in [true, false] {
        drive(&setup, false, keep, true, true)?;
        let uninstall = root.join("uninstall.exe");
        let reg = CURRENT_USER.open(REG)?;
        assert_eq!(
            reg.get_string("UninstallString")?,
            format!("\"{}\" --uninstall", uninstall.display())
        );
        assert_eq!(reg.get_string("DisplayVersion")?, env!("CARGO_PKG_VERSION"));
        drop(reg);
        let app = fs::read(root.join("zeuxis.exe"))?;
        let release = setup
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(dist::NATIVE.triple)
            .join("release/zeuxis.exe");
        assert_eq!(dist::sha256(&app), dist::sha256(&fs::read(release)?));
        assert!(links.iter().all(|p| p.exists() == keep));
        if keep {
            fs::create_dir_all(&roaming)?;
            fs::create_dir_all(&local)?;
            fs::write(roaming.join("settings.json"), b"{\"auto_update\":false}")?;
            fs::write(local.join("capture-counter"), b"34")?;
            // Emulate the preceding installed version, then use the actual downloaded
            // setup entry point and require it to relaunch the Settings-only app.
            let mut previous = dist::Installation::read(&root)?.unwrap();
            previous.version = "0.0.0".parse()?;
            fs::write(root.join("install.json"), serde_json::to_vec(&previous)?)?;
            CURRENT_USER
                .create(REG)?
                .set_string("DisplayVersion", "0.0.0")?;
            let downloaded = local.join("Zeuxis-Update.exe");
            fs::copy(&setup, &downloaded)?;
            let mut previous_process = Command::new(&setup).arg("--verify").spawn()?;
            let previous_pid = previous_process.id();
            ensure!(
                previous_process.wait()?.success(),
                "Setup verification failed"
            );
            let mut update = Command::new(downloaded)
                .args(["--update", "settings", &previous_pid.to_string()])
                .spawn()?;
            until(|| update.try_wait().ok().flatten().is_some())?;
            ensure!(update.wait()?.success(), "Update helper failed");
            assert_eq!(
                dist::Installation::read(&root)?.unwrap().shortcuts,
                [true, true]
            );
            assert_eq!(
                CURRENT_USER.open(REG)?.get_string("DisplayVersion")?,
                env!("CARGO_PKG_VERSION")
            );
            let class: Vec<_> = "Zeuxis.SettingsHost".encode_utf16().chain([0]).collect();
            until(|| unsafe { !FindWindowW(class.as_ptr(), null()).is_null() })?;
            let form_class: Vec<_> = "Zeuxis.Preferences".encode_utf16().chain([0]).collect();
            let pane_class: Vec<_> = "Zeuxis.Preferences.Page"
                .encode_utf16()
                .chain([0])
                .collect();
            until(|| unsafe {
                let form = FindWindowW(form_class.as_ptr(), null());
                if form.is_null() {
                    return false;
                }
                let pane = FindWindowExW(form, null_mut(), pane_class.as_ptr(), null());
                !pane.is_null()
                    && SendMessageW(GetDlgItem(pane, 705), CB_GETCURSEL, 0, 0) > 0
                    && SendMessageW(GetDlgItem(pane, 706), WM_GETTEXTLENGTH, 0, 0) > 0
            })?;
            until(|| {
                fs::read_to_string(local.join(dist::SEEN_RELEASE))
                    .is_ok_and(|v| v == env!("CARGO_PKG_VERSION"))
            })?;
            // A subsequent Settings launch starts on General even though the
            // successful upgrade remains recorded in install.json.
            let mut next = Command::new(root.join("zeuxis.exe"))
                .arg("settings")
                .spawn()?;
            until(|| unsafe {
                let mut form = null_mut();
                loop {
                    form = FindWindowExW(null_mut(), form, form_class.as_ptr(), null());
                    if form.is_null() {
                        return false;
                    }
                    let mut pid = 0;
                    GetWindowThreadProcessId(form, &mut pid);
                    if pid == next.id() {
                        let pane = FindWindowExW(form, null_mut(), pane_class.as_ptr(), null());
                        if pane.is_null() || GetDlgItem(pane, 201).is_null() {
                            return false;
                        }
                        PostMessageW(form, WM_CLOSE, 0, 0);
                        return true;
                    }
                }
            })?;
            until(|| next.try_wait().ok().flatten().is_some())?;
            drive(&uninstall, true, false, true, false)?;
            assert!(uninstall.exists());
        }
        // Verify that the only preferences subject to removal still belong to this fixture.
        ensure!(
            fs::read(roaming.join("settings.json"))? == b"{\"auto_update\":false}"
                && fs::read(local.join("capture-counter"))? == b"34",
            "Fixture settings changed"
        );
        drive(&uninstall, true, false, keep, true)?;
        until(|| !root.exists() && CURRENT_USER.open(REG).is_err())?;
        assert!(links.iter().all(|p| !p.exists()));
        assert_eq!(roaming.join("settings.json").exists(), keep);
        assert_eq!(local.join("capture-counter").exists(), keep);
    }
    Ok(())
}
