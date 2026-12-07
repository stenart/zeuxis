// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::Result;
use std::{
    fs::OpenOptions,
    io::{Read, Seek, Write},
    path::Path,
};
use zeuxis_distribution::SEEN_RELEASE;

pub const RELEASES: &[(&str, &[&str])] = include!(concat!(env!("OUT_DIR"), "/changelog.rs"));
const CURRENT: &str = env!("CARGO_PKG_VERSION");

pub fn current() -> Option<usize> {
    RELEASES.iter().position(|(v, _)| *v == CURRENT)
}
pub fn label(version: &str) -> String {
    match version {
        CURRENT => crate::tr!("message.current-release", version = version).to_string(),
        "Unreleased" => crate::i18n::tr("Unreleased"),
        _ => format!("v{version}"),
    }
}
pub fn changes(index: usize) -> String {
    let changes = RELEASES[index].1;
    if changes.is_empty() {
        return crate::i18n::tr("No changes recorded for this release.");
    }
    changes
        .iter()
        .map(|s| format!("• {s}"))
        .collect::<Vec<_>>()
        .join("\r\n")
}
pub fn selection(index: usize) -> String {
    if let Some(release) = index.checked_sub(1) {
        return changes(release);
    }
    RELEASES
        .iter()
        .enumerate()
        .map(|(i, (version, _))| format!("{}\r\n{}", label(version), changes(i)))
        .collect::<Vec<_>>()
        .join("\r\n\r\n")
}
pub fn after_update(show: impl FnOnce() -> Result<()>) -> Result<()> {
    use zeuxis_distribution as dist;
    if current().is_some()
        && let Some(record) = dist::managed_installation()
        && record.upgraded_from.is_some()
        && record.version.to_string() == CURRENT
    {
        show_once(&dist::local_dir()?.join(SEEN_RELEASE), CURRENT, show)?;
    }
    Ok(())
}
fn show_once(path: &Path, version: &str, show: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    // A tray and a separate Settings host can start together. A failed display
    // leaves the previous version intact so a later launch can try again.
    file.lock()?;
    let mut seen = Vec::new();
    file.read_to_end(&mut seen)?;
    if seen != version.as_bytes() {
        show()?;
        file.rewind()?;
        file.set_len(0)?;
        file.write_all(version.as_bytes())?;
        file.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn acknowledges_only_a_displayed_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let marker = dir.path().join(SEEN_RELEASE);
        assert!(show_once(&marker, "1.1.0", || anyhow::bail!("display failed")).is_err());
        let mut shown = Vec::new();
        for version in ["1.1.0", "1.1.0", "1.3.0", "1.3.0"] {
            show_once(&marker, version, || {
                shown.push(version);
                Ok(())
            })?;
        }
        assert_eq!(shown, ["1.1.0", "1.3.0"]);
        Ok(())
    }
}
