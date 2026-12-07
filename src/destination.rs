// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::settings::{unique, wide};
use anyhow::{Context, Result, ensure};
use opendal::{Operator, services::Fs};
use std::{
    fs,
    path::{Component, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS},
    Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
};

struct Staging {
    path: PathBuf,
    published: bool,
}
impl Drop for Staging {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}
pub struct Receipt {
    pub key: String,
    pub local_path: Option<PathBuf>,
}
impl std::fmt::Display for Receipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.local_path {
            Some(p) => write!(f, "{}", p.display()),
            None => f.write_str(&self.key),
        }
    }
}
// Name candidates are root-relative OpenDAL keys with '/' separators. A
// backend atomically claims one, then returns the identifier needed for readback.
pub trait Store {
    fn label(&self) -> String;
    fn publish(&self, bytes: &[u8], key: &dyn Fn(u32) -> Result<String>) -> Result<Receipt>;
    fn read(&self, receipt: &Receipt) -> Result<Vec<u8>>;
}
struct LocalDestination {
    root: PathBuf,
    runtime: tokio::runtime::Runtime,
}
pub fn local(root: PathBuf) -> Result<Box<dyn Store>> {
    Ok(Box::new(LocalDestination {
        root,
        runtime: tokio::runtime::Builder::new_current_thread().build()?,
    }))
}
impl Store for LocalDestination {
    fn label(&self) -> String {
        self.root.display().to_string()
    }
    fn read(&self, receipt: &Receipt) -> Result<Vec<u8>> {
        Ok(fs::read(
            receipt
                .local_path
                .as_ref()
                .context("Missing local delivery path")?,
        )?)
    }
    // The operator only sees the private stage basename. Windows commits it
    // without replacement, including on local volumes that lack hard links.
    fn publish(&self, bytes: &[u8], name: &dyn Fn(u32) -> Result<String>) -> Result<Receipt> {
        let root = &self.root;
        let first = PathBuf::from(name(0)?);
        ensure!(
            !first.as_os_str().is_empty()
                && first
                    .components()
                    .all(|c| matches!(c, Component::Normal(_))),
            "Invalid destination name"
        );
        fs::create_dir_all(root)?;
        let root_dir = root.canonicalize()?;
        let parent = first.parent().context("Missing output directory")?;
        let mut dir = root_dir.clone();
        for segment in parent.components() {
            dir.push(segment);
            match fs::create_dir(&dir) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
            dir = dir.canonicalize()?;
            ensure!(
                dir.starts_with(&root_dir) && dir.is_dir(),
                "Template subfolder is outside the destination"
            );
        }
        let basename = format!(".zeuxis-{}.tmp", unique());
        let stage_path = dir.join(&basename);
        // Reserve the name exclusively before handing it to OpenDAL.
        let reservation = fs::File::create_new(&stage_path)?;
        let mut stage = Staging {
            path: stage_path,
            published: false,
        };
        let op = Operator::new(
            Fs::default().root(
                dir.to_str()
                    .context("OpenDAL requires a Unicode folder path")?,
            ),
        )?;
        self.runtime.block_on(async {
            let mut writer = op.writer(&basename).await?;
            for chunk in bytes.chunks(1024 * 1024) {
                writer.write(chunk.to_vec()).await?;
            }
            writer.close().await
        })?;
        reservation.sync_all()?;
        drop(reservation);
        for collision in 0..=u32::MAX {
            let relative = if collision == 0 {
                first.clone()
            } else {
                PathBuf::from(name(collision)?)
            };
            ensure!(
                relative.parent() == Some(parent)
                    && relative
                        .components()
                        .all(|c| matches!(c, Component::Normal(_))),
                "Collision suffix must keep the destination folder"
            );
            let dest = dir.join(relative.file_name().context("Missing filename")?);
            if unsafe {
                MoveFileExW(
                    wide(&stage.path).as_ptr(),
                    wide(&dest).as_ptr(),
                    MOVEFILE_WRITE_THROUGH,
                )
            } != 0
            {
                stage.published = true;
                return Ok(Receipt {
                    key: relative.to_string_lossy().replace('\\', "/"),
                    local_path: Some(root.join(relative)),
                });
            }
            let e = std::io::Error::last_os_error();
            if !matches!(
                e.raw_os_error().map(|n| n as u32),
                Some(ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS)
            ) {
                return Err(e.into());
            }
        }
        anyhow::bail!("No unused filename remains")
    }
}
