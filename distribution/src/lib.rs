// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{digest, signature};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};

#[derive(Clone, Copy)]
pub struct Target {
    pub triple: &'static str,
    pub setup: &'static str,
    pub manifest: &'static str,
    pub signature: &'static str,
    pub machine: u16,
}
pub const X64: Target = Target {
    triple: "x86_64-pc-windows-msvc",
    setup: "Zeuxis-Setup-x64.exe",
    manifest: "zeuxis-update-x64.json",
    signature: "zeuxis-update-x64.sig",
    machine: 0x8664,
};
pub const ARM64: Target = Target {
    triple: "aarch64-pc-windows-msvc",
    setup: "Zeuxis-Setup-arm64.exe",
    manifest: "zeuxis-update-arm64.json",
    signature: "zeuxis-update-arm64.sig",
    machine: 0xaa64,
};
#[cfg(target_arch = "x86_64")]
pub const NATIVE: Target = X64;
#[cfg(target_arch = "aarch64")]
pub const NATIVE: Target = ARM64;
pub const SETUP: &str = NATIVE.setup;
pub const MANIFEST: &str = NATIVE.manifest;
pub const SIGNATURE: &str = NATIVE.signature;
pub const SEEN_RELEASE: &str = "release-notes.seen";
pub const MAX_SETUP: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Interval {
    SixHours,
    TwelveHours,
    #[default]
    Daily,
    Weekly,
}
impl Interval {
    pub const ALL: [Self; 4] = [Self::SixHours, Self::TwelveHours, Self::Daily, Self::Weekly];
    pub fn seconds(self) -> u64 {
        (match self {
            Self::SixHours => 6,
            Self::TwelveHours => 12,
            Self::Daily => 24,
            Self::Weekly => 168,
        }) * 3600u64
    }
}

pub fn known(id: &windows_sys::core::GUID) -> Result<PathBuf> {
    unsafe {
        let mut ptr = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(
            id,
            KF_FLAG_DONT_VERIFY as u32,
            std::ptr::null_mut(),
            &mut ptr,
        );
        ensure!(hr >= 0, "Windows folder lookup failed ({hr:#x})");
        let mut n = 0;
        while *ptr.add(n) != 0 {
            n += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(ptr, n));
        CoTaskMemFree(ptr.cast());
        Ok(path.into())
    }
}
pub fn install_dir() -> Result<PathBuf> {
    Ok(known(&FOLDERID_UserProgramFiles)?.join("Zeuxis"))
}
pub fn local_dir() -> Result<PathBuf> {
    Ok(known(&FOLDERID_LocalAppData)?.join("Zeuxis"))
}
pub fn roaming_dir() -> Result<PathBuf> {
    Ok(known(&FOLDERID_RoamingAppData)?.join("Zeuxis"))
}
pub fn shortcuts() -> Result<[PathBuf; 2]> {
    Ok([
        known(&FOLDERID_Programs)?.join("Zeuxis.lnk"),
        known(&FOLDERID_Desktop)?.join("Zeuxis.lnk"),
    ])
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Installation {
    pub product: String,
    pub version: Version,
    pub shortcuts: [bool; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgraded_from: Option<Version>,
}
impl Installation {
    pub fn new(version: Version, shortcuts: [bool; 2], previous: Option<&Self>) -> Self {
        let upgraded_from = previous.and_then(|old| {
            if old.version < version {
                Some(old.version.clone())
            } else if old.version == version {
                old.upgraded_from.clone()
            } else {
                None
            }
        });
        Self {
            product: "Zeuxis".into(),
            version,
            shortcuts,
            upgraded_from,
        }
    }
    pub fn read(root: &Path) -> Result<Option<Self>> {
        let bytes = match std::fs::read(root.join("install.json")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let record: Self = serde_json::from_slice(&bytes)?;
        ensure!(record.product == "Zeuxis", "Unexpected installation record");
        Ok(Some(record))
    }
}
pub fn runtime_lock(local: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(local)?;
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(local.join("runtime.lock"))?)
}
pub fn enter_runtime() -> Result<Option<std::fs::File>> {
    if !managed() {
        return Ok(None);
    }
    let f = runtime_lock(&local_dir()?)?;
    f.try_lock_shared()
        .map_err(|e| anyhow::anyhow!("Zeuxis maintenance is in progress: {e}"))?;
    Ok(Some(f))
}
pub fn managed() -> bool {
    managed_installation().is_some()
}
pub fn managed_installation() -> Option<Installation> {
    let result = || -> Result<Option<Installation>> {
        let root = install_dir()?;
        if std::env::current_exe()?.canonicalize()? == root.join("zeuxis.exe").canonicalize()? {
            Installation::read(&root)
        } else {
            Ok(None)
        }
    };
    result().ok().flatten()
}
pub fn sha256(bytes: &[u8]) -> String {
    digest::digest(&digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: Version,
    pub target: String,
    pub asset: String,
    pub size: usize,
    pub sha256: String,
}
impl Manifest {
    pub fn new(target: Target, version: Version, bytes: &[u8]) -> Self {
        Self {
            version,
            target: target.triple.into(),
            asset: target.setup.into(),
            size: bytes.len(),
            sha256: sha256(bytes),
        }
    }
    pub fn verify(
        target: Target,
        raw: &[u8],
        sig: &[u8],
        key: &str,
        expected: &Version,
    ) -> Result<Self> {
        let public = STANDARD.decode(key.trim())?;
        signature::UnparsedPublicKey::new(&signature::ED25519, public)
            .verify(raw, sig)
            .map_err(|_| anyhow::anyhow!("Invalid release signature"))?;
        let m: Self = serde_json::from_slice(raw)?;
        ensure!(
            &m.version == expected
                && m.target == target.triple
                && m.asset == target.setup
                && (1..=MAX_SETUP).contains(&m.size),
            "Release manifest does not match this update"
        );
        Ok(m)
    }
    pub fn verify_file(&self, bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() == self.size && sha256(bytes) == self.sha256,
            "Installer integrity check failed"
        );
        Ok(())
    }
}
