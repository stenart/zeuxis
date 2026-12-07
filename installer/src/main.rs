// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![windows_subsystem = "windows"]
mod dialog;
mod maintenance;
mod payload;
mod shell;
use anyhow::{Context, Result, bail, ensure};
use maintenance::Paths;
use std::{fs, path::Path, process::Command};
use windows_sys::Win32::{Foundation::*, System::Threading::*, UI::WindowsAndMessaging::*};
use zeuxis_distribution::Installation;
fn wait(pid: u32, timeout: u32) -> Result<()> {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            ensure!(
                GetLastError() == ERROR_INVALID_PARAMETER,
                "Cannot wait for Zeuxis"
            );
            return Ok(());
        }
        let status = WaitForSingleObject(h, timeout);
        CloseHandle(h);
        ensure!(status == WAIT_OBJECT_0, "Zeuxis is still running");
    }
    Ok(())
}
// Only ask the installed executable to close. Its UI owns unsaved edits and active captures.
fn close_hosts(app: &Path) -> Result<()> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    unsafe {
        for class in ["Zeuxis.Resident", "Zeuxis.SettingsHost"] {
            let mut h = std::ptr::null_mut();
            loop {
                h = FindWindowExW(
                    std::ptr::null_mut(),
                    h,
                    dialog::wide(class).as_ptr(),
                    std::ptr::null(),
                );
                if h.is_null() {
                    break;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if proc.is_null() {
                    continue;
                }
                let mut buf = vec![0u16; 32768];
                let mut n = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut n) != 0;
                CloseHandle(proc);
                if ok
                    && Path::new(&OsString::from_wide(&buf[..n as usize])).canonicalize()?
                        == app.canonicalize()?
                {
                    PostMessageW(
                        h,
                        RegisterWindowMessageW(dialog::wide("Zeuxis.CloseForMaintenance").as_ptr()),
                        0,
                        0,
                    );
                    wait(pid, INFINITE)?;
                    h = std::ptr::null_mut();
                }
            }
        }
    }
    Ok(())
}
fn stop_for_maintenance(p: &Paths, installed: bool) -> Result<fs::File> {
    let runtime = zeuxis_distribution::runtime_lock(&p.local)?;
    let app = p.root.join("zeuxis.exe");
    loop {
        // A host acquiring its shared lock may still be creating its window.
        if installed && app.try_exists()? {
            close_hosts(&app)?;
        }
        match runtime.try_lock() {
            Ok(()) => return Ok(runtime),
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(100))
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}
fn run() -> Result<()> {
    use windows::Win32::System::Com::*;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let me = std::env::current_exe()?;
    if args == ["--verify"] {
        payload::unpack(&fs::read(&me)?)?;
        return Ok(());
    }
    let p = Paths::user()?;
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--uninstall"] => {
            ensure!(
                me.canonicalize()? == p.root.join("uninstall.exe").canonicalize()?,
                "Invalid uninstaller location"
            );
            let Some(flags) = dialog::choose(true, [true, false])? else {
                return Ok(());
            };
            let temp = tempfile::Builder::new()
                .prefix("Zeuxis-Uninstall-")
                .suffix(".exe")
                .tempfile()?
                .into_temp_path();
            fs::copy(&me, &temp)?;
            let path = temp.keep()?;
            if let Err(e) = Command::new(&path)
                .current_dir(std::env::temp_dir())
                .args([
                    "--finish-uninstall",
                    if flags[0] { "keep" } else { "remove" },
                    &std::process::id().to_string(),
                ])
                .spawn()
            {
                let _ = fs::remove_file(path);
                return Err(e.into());
            }
        }
        ["--finish-uninstall", mode, pid] if matches!(*mode, "keep" | "remove") => {
            ensure!(
                me.parent() == Some(std::env::temp_dir().as_path())
                    && me
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("Zeuxis-Uninstall-"),
                "Invalid uninstall helper"
            );
            self_replace::self_delete()?;
            wait(pid.parse()?, 60_000)?;
            let lock = p.lock()?;
            let runtime = stop_for_maintenance(&p, Installation::read(&p.root)?.is_some())?;
            maintenance::uninstall(&p, *mode == "keep")?;
            drop(runtime);
            maintenance::remove(&p.local.join("runtime.lock"))?;
            drop(lock);
            let _ = fs::remove_dir(&p.local);
        }
        [] | ["--update", _, _] => {
            let update = !args.is_empty();
            let mode = if update {
                ensure!(
                    matches!(args[1].as_str(), "tray" | "settings"),
                    "Unknown restart mode"
                );
                wait(args[2].parse()?, 60_000)?;
                Some(args[1].as_str())
            } else {
                None
            };
            let initial = Installation::read(&p.root)?;
            let selected = if update {
                None
            } else {
                let Some(flags) =
                    dialog::choose(false, initial.as_ref().map_or([false; 2], |s| s.shortcuts))?
                else {
                    return Ok(());
                };
                Some(flags)
            };
            let result = (|| -> Result<()> {
                let _lock = p.lock()?;
                maintenance::recover(&p)?;
                let old = Installation::read(&p.root)?;
                let data = fs::read(&me)?;
                let payload = payload::unpack(&data)?;
                let version = env!("CARGO_PKG_VERSION").parse()?;
                let flags = if update {
                    let old = old.context("Managed installation is missing")?;
                    ensure!(version > old.version, "Release is already installed");
                    old.shortcuts
                } else {
                    ensure!(
                        initial == old,
                        "The installation changed while setup was open. Run setup again."
                    );
                    selected.context("Missing shortcut choices")?
                };
                let _runtime = stop_for_maintenance(&p, initial.is_some())?;
                maintenance::install(
                    &p,
                    &payload.app,
                    payload.stub,
                    &Installation {
                        product: "Zeuxis".into(),
                        version,
                        shortcuts: flags,
                    },
                )?;
                Ok(())
            })();
            if let Some(mode) = mode {
                if me.parent() == Some(p.local.as_path())
                    && me.file_name() == Some("Zeuxis-Update.exe".as_ref())
                {
                    self_replace::self_delete()?;
                }
                if p.root.join("zeuxis.exe").is_file() {
                    Command::new(p.root.join("zeuxis.exe")).arg(mode).spawn()?;
                }
            }
            result?;
        }
        _ => bail!("Invalid setup command"),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Zeuxis Setup: {e:#}");
        if !std::env::args().any(|s| s == "--verify") {
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    dialog::wide(&format!("{e:#}")).as_ptr(),
                    dialog::wide("Zeuxis").as_ptr(),
                    MB_ICONERROR,
                );
            }
        }
        std::process::exit(1)
    }
}
