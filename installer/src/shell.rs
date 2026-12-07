// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{System::Com::*, UI::Shell::*},
    core::{HSTRING, Interface, PCWSTR},
};
use windows_registry::CURRENT_USER;
use zeuxis_distribution::Installation;
pub const REGISTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Zeuxis";

fn link() -> Result<(IShellLinkW, IPersistFile)> {
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }?;
    let file = link.cast()?;
    Ok((link, file))
}
pub fn link_target(path: &Path) -> Result<Option<PathBuf>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let (link, file) = link()?;
    let mut target = vec![0u16; 32768];
    unsafe {
        file.Load(&HSTRING::from(path.as_os_str()), STGM_READ)?;
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
    }
    let n = target
        .iter()
        .position(|v| *v == 0)
        .context("Invalid shortcut")?;
    Ok(Some(OsString::from_wide(&target[..n]).into()))
}
pub fn set_link(path: &Path, target: &Path, wanted: bool) -> Result<()> {
    let existing = match link_target(path) {
        Ok(target) => target,
        // An unrelated replacement may no longer be a shell link at all.
        Err(_) if !wanted => return Ok(()),
        Err(err) => return Err(err),
    };
    if let Some(existing) = existing {
        if existing != target {
            ensure!(!wanted, "Shortcut already exists at {}", path.display());
            return Ok(());
        }
        if !wanted {
            std::fs::remove_file(path)?;
        }
    } else if wanted {
        std::fs::create_dir_all(path.parent().context("Missing shortcut directory")?)?;
        let (link, file) = link()?;
        unsafe {
            let target = HSTRING::from(target.as_os_str());
            link.SetPath(PCWSTR(target.as_ptr()))?;
            // Publish without overwriting another shortcut.
            let tmp = tempfile::Builder::new()
                .suffix(".lnk")
                .tempfile_in(path.parent().unwrap())?
                .into_temp_path();
            file.Save(&HSTRING::from(tmp.as_os_str()), true)?;
            tmp.persist_noclobber(path)?;
        }
    }
    Ok(())
}
pub fn check_registration(key: &str, root: &Path) -> Result<()> {
    if let Some(reg) = open_registration(key)? {
        ensure!(
            reg.get_string("InstallLocation").ok().as_deref() == root.to_str(),
            "Installed apps entry belongs to another installation"
        );
    }
    Ok(())
}
fn open_registration(key: &str) -> Result<Option<windows_registry::Key>> {
    match CURRENT_USER.open(key) {
        Ok(k) => Ok(Some(k)),
        Err(e) if e.code().0 == 0x80070002u32 as i32 => Ok(None),
        Err(e) => Err(e.into()),
    }
}
pub fn register(key: &str, root: &Path, state: Option<&Installation>) -> Result<()> {
    check_registration(key, root)?;
    if let Some(state) = state {
        let reg = CURRENT_USER.create(key)?;
        reg.set_string("InstallLocation", root.to_string_lossy())?;
        reg.set_string("DisplayName", "Zeuxis")?;
        reg.set_string("DisplayVersion", state.version.to_string())?;
        reg.set_string("DisplayIcon", root.join("zeuxis.exe").to_string_lossy())?;
        reg.set_string(
            "UninstallString",
            format!("\"{}\" --uninstall", root.join("uninstall.exe").display()),
        )?;
        reg.set_u32("NoModify", 1)?;
        reg.set_u32("NoRepair", 1)?;
    } else if open_registration(key)?.is_some() {
        CURRENT_USER.remove_tree(key)?;
    }
    Ok(())
}
