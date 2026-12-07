// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::shell;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use zeuxis_distribution::Installation;
pub struct Paths {
    pub root: PathBuf,
    pub links: [PathBuf; 2],
    pub registry: String,
    pub local: PathBuf,
    pub roaming: PathBuf,
}
impl Paths {
    pub fn user() -> Result<Self> {
        use zeuxis_distribution as d;
        Ok(Self {
            root: d::install_dir()?,
            links: d::shortcuts()?,
            registry: shell::REGISTRY.into(),
            local: d::local_dir()?,
            roaming: d::roaming_dir()?,
        })
    }
    pub fn lock(&self) -> Result<fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        fs::create_dir_all(&self.local)?;
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE)
            .open(self.local.join("maintenance.lock"))
            .context("Another installation operation is in progress")
    }
    fn integrate(&self, previous: [bool; 2], state: Option<&Installation>) -> Result<()> {
        let flags = state.map_or([false; 2], |s| s.shortcuts);
        for (i, (path, wanted)) in self.links.iter().zip(flags).enumerate() {
            if previous[i] || wanted {
                shell::set_link(path, &self.root.join("zeuxis.exe"), wanted)?;
            }
        }
        shell::register(&self.registry, &self.root, state)
    }
}
const FILES: [&str; 3] = ["zeuxis.exe", "uninstall.exe", "install.json"];
pub fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        r => Ok(r?),
    }
}
// All replacements share a single scratch file in the locked transaction directory.
fn write(stage: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let scratch = stage.join("writing");
    remove(&scratch)?;
    let mut file = fs::File::create_new(&scratch)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(scratch, path)?;
    Ok(())
}
#[derive(Serialize, Deserialize)]
struct Journal {
    old: Option<Installation>,
    links: [bool; 2],
    changed: [bool; 2],
}
const OWNER: &[u8] = b"Zeuxis installation transaction v1";
fn plain_directory(dir: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir()
            && meta.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                == 0,
        "Unexpected installation directory {}",
        dir.display()
    );
    Ok(())
}
fn clean(dir: &Path) -> Result<()> {
    remove(&dir.join("writing"))?;
    for name in FILES {
        remove(&dir.join(name))?;
    }
    remove(&dir.join("rollback.json"))?;
    remove(&dir.join("owner"))?;
    fs::remove_dir(dir)?;
    Ok(())
}
pub fn recover(p: &Paths) -> Result<()> {
    if !p.root.try_exists()? {
        return Ok(());
    }
    plain_directory(&p.root)?;
    let stage = p.root.join(".zeuxis-transaction");
    if !stage.try_exists()? {
        return Ok(());
    }
    plain_directory(&stage)?;
    if fs::read_dir(&stage)?.next().is_none() {
        fs::remove_dir(&stage)?;
        return Ok(());
    }
    ensure!(
        fs::read(stage.join("owner")).ok().as_deref() == Some(OWNER),
        "Unrecognized installer transaction directory"
    );
    if stage.join("rollback.json").try_exists()? {
        let journal: Journal = serde_json::from_slice(&fs::read(stage.join("rollback.json"))?)?;
        for name in FILES {
            let path = p.root.join(name);
            if journal.old.is_some() {
                let backup = fs::read(stage.join(name))?;
                if fs::read(&path).ok().as_ref() != Some(&backup) {
                    write(&stage, &path, &backup)?;
                }
            } else {
                remove(&path)?;
            }
        }
        for (i, (link, wanted)) in p.links.iter().zip(journal.links).enumerate() {
            if journal.changed[i] {
                shell::set_link(link, &p.root.join("zeuxis.exe"), wanted)?;
            }
        }
        shell::register(&p.registry, &p.root, journal.old.as_ref())?;
        remove(&stage.join("rollback.json"))?;
    }
    clean(&stage)
}
pub fn install(p: &Paths, app: &[u8], stub: &[u8], state: &Installation) -> Result<()> {
    fs::create_dir_all(&p.root)?;
    recover(p)?;
    let old = Installation::read(&p.root)?;
    if let Some(previous) = &old {
        ensure!(state.version >= previous.version, "Downgrade refused");
    }
    shell::check_registration(&p.registry, &p.root)?;
    let previous = old.as_ref().map_or([false; 2], |s| s.shortcuts);
    let changed = std::array::from_fn(|i| previous[i] || state.shortcuts[i]);
    let mut links = [false; 2];
    for (i, path) in p.links.iter().enumerate() {
        if !changed[i] {
            continue;
        }
        if let Some(target) = shell::link_target(path)? {
            ensure!(
                previous[i] || !state.shortcuts[i],
                "A shortcut already exists at {}",
                path.display()
            );
            links[i] = target == p.root.join("zeuxis.exe");
            ensure!(
                links[i] || !state.shortcuts[i],
                "The shortcut {} already exists",
                path.display()
            );
        }
    }
    for name in FILES {
        ensure!(
            p.root.join(name).try_exists()? == old.is_some(),
            "Unexpected installation file {name}"
        );
    }
    let stage = p.root.join(".zeuxis-transaction");
    fs::create_dir(&stage)?;
    fs::write(stage.join("owner"), OWNER)?;
    let prepare = (|| -> Result<()> {
        if old.is_some() {
            for name in FILES {
                write(&stage, &stage.join(name), &fs::read(p.root.join(name))?)?;
            }
        }
        write(
            &stage,
            &stage.join("rollback.json"),
            &serde_json::to_vec(&Journal {
                old,
                links,
                changed,
            })?,
        )
    })();
    if let Err(e) = prepare {
        clean(&stage)?;
        return Err(e);
    }
    let result = (|| -> Result<()> {
        write(&stage, &p.root.join("zeuxis.exe"), app)?;
        write(&stage, &p.root.join("uninstall.exe"), stub)?;
        p.integrate(previous, Some(state))?;
        write(
            &stage,
            &p.root.join("install.json"),
            &serde_json::to_vec(state)?,
        )?;
        remove(&stage.join("rollback.json"))
    })();
    if let Err(e) = result {
        recover(p).context(format!("Installation failed ({e}); recovery pending"))?;
        return Err(e);
    }
    clean(&stage)
}
pub fn uninstall(p: &Paths, keep: bool) -> Result<()> {
    recover(p)?;
    let record = Installation::read(&p.root)?.context("No managed Zeuxis installation")?;
    shell::check_registration(&p.registry, &p.root)?;
    // Keep the record and uninstaller until all repeatable cleanup has succeeded.
    remove(&p.root.join("zeuxis.exe"))?;
    for (i, link) in p.links.iter().enumerate() {
        if record.shortcuts[i] {
            shell::set_link(link, &p.root.join("zeuxis.exe"), false)?;
        }
    }
    remove(&p.local.join("updates.json"))?;
    remove(&p.local.join(zeuxis_distribution::SEEN_RELEASE))?;
    remove(&p.local.join("Zeuxis-Update.exe"))?;
    if !keep {
        for (dir, names) in [
            (&p.roaming, &["settings.json", "settings.lock"][..]),
            (
                &p.local,
                &[
                    "settings.json",
                    "settings.lock",
                    "capture-counter",
                    "capture-counter.lock",
                ][..],
            ),
        ] {
            for name in names {
                remove(&dir.join(name))?;
            }
        }
        let _ = fs::remove_dir(&p.roaming);
    }
    shell::register(&p.registry, &p.root, None)?;
    remove(&p.root.join("uninstall.exe"))?;
    remove(&p.root.join("install.json"))?;
    let _ = fs::remove_dir(&p.root);
    Ok(())
}

#[cfg(test)]
mod tests;
