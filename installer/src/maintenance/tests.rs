// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use windows::Win32::System::Com::*;
use windows_registry::CURRENT_USER;

#[test]
fn shortcuts_registration_upgrade_recovery_and_removal() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let temp = tempfile::tempdir()?;
    for (index, flags) in [[false, false], [true, false], [false, true], [true, true]]
        .into_iter()
        .enumerate()
    {
        let base = temp.path().join(index.to_string());
        let p = Paths {
            root: base.join("program/Zeuxis"),
            links: [base.join("menu.lnk"), base.join("desktop.lnk")],
            registry: format!(
                r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Zeuxis-Test-{}-{index}",
                std::process::id()
            ),
            local: base.join("local"),
            roaming: base.join("roaming"),
        };
        let lock = p.lock()?;
        assert!(p.lock().is_err());
        fs::create_dir_all(&p.roaming)?;
        let mut s = Installation::new("1.0.0".parse()?, flags, None);
        assert!(s.upgraded_from.is_none());
        install(&p, b"old", b"stub", &s)?;
        install(&p, b"old", b"stub", &s)?;
        let reg = CURRENT_USER.open(&p.registry)?;
        assert_eq!(reg.get_string("DisplayName")?, "Zeuxis");
        assert!(
            reg.get_string("UninstallString")?
                .contains("uninstall.exe\" --uninstall")
        );
        for (i, path) in p.links.iter().enumerate() {
            assert_eq!(
                shell::link_target(path)?,
                flags[i].then(|| p.root.join("zeuxis.exe"))
            );
        }
        fs::write(p.root.join("capture.png"), b"user data")?;
        fs::write(p.roaming.join("settings.json"), b"prefs")?;
        fs::write(p.local.join("capture-counter"), "42")?;
        // Simulate an interruption after replacing the app and before registering its version.
        let stage = p.root.join(".zeuxis-transaction");
        fs::create_dir(&stage)?;
        fs::write(stage.join("owner"), OWNER)?;
        for name in FILES {
            fs::copy(p.root.join(name), stage.join(name))?;
        }
        write(
            &stage,
            &stage.join("rollback.json"),
            &serde_json::to_vec(&Journal {
                old: Some(s.clone()),
                links: flags,
                changed: flags,
            })?,
        )?;
        fs::write(stage.join("writing"), b"interrupted temporary data")?;
        fs::write(p.root.join("zeuxis.exe"), b"partial")?;
        recover(&p)?;
        assert_eq!(fs::read(p.root.join("zeuxis.exe"))?, b"old");
        s = Installation::new("1.1.0".parse()?, flags, Some(&s));
        // Deny replacement of the second executable after the app has been staged.
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(p.root.join("uninstall.exe"))?;
        assert!(install(&p, b"new", b"stub2", &s).is_err());
        assert_eq!(fs::read(p.root.join("zeuxis.exe"))?, b"old");
        assert_eq!(reg.get_string("DisplayVersion")?, "1.0.0");
        assert!(
            Installation::read(&p.root)?
                .unwrap()
                .upgraded_from
                .is_none()
        );
        assert!(!stage.exists());
        drop(held);
        install(&p, b"new", b"stub2", &s)?;
        assert_eq!(reg.get_string("DisplayVersion")?, "1.1.0");
        assert_eq!(
            Installation::read(&p.root)?.unwrap().upgraded_from,
            Some("1.0.0".parse()?)
        );
        assert_eq!(Installation::new(s.version.clone(), flags, Some(&s)), s);
        fs::write(p.local.join(zeuxis_distribution::SEEN_RELEASE), "1.1.0")?;
        drop(reg);
        let keep = index % 2 == 0;
        uninstall(&p, keep)?;
        drop(lock);
        assert_eq!(p.local.join("capture-counter").exists(), keep);
        assert!(!p.local.join(zeuxis_distribution::SEEN_RELEASE).exists());
        assert_eq!(p.roaming.join("settings.json").exists(), keep);
        assert!(CURRENT_USER.open(&p.registry).is_err());
        assert!(p.links.iter().all(|l| !l.exists()));
        assert_eq!(fs::read(p.root.join("capture.png"))?, b"user data");
        for name in FILES {
            assert!(!p.root.join(name).exists());
        }
    }
    unsafe {
        CoUninitialize();
    }
    Ok(())
}
