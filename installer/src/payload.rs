// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::io::{Cursor, Read};
use zeuxis_distribution::{MAX_SETUP, sha256};

#[derive(Deserialize)]
struct Header {
    format: String,
    compressed: usize,
    size: usize,
    sha256: String,
    version: String,
}
pub struct Payload<'a> {
    pub stub: &'a [u8],
    pub app: Vec<u8>,
}
pub fn unpack(exe: &[u8]) -> Result<Payload<'_>> {
    ensure!(
        exe.ends_with(b"ZEUXIS01") && exe.len() >= 12,
        "Missing installer payload"
    );
    let end = exe.len() - 12;
    let n = u32::from_le_bytes(exe[end..end + 4].try_into()?) as usize;
    ensure!(n <= 4096 && n <= end, "Invalid installer metadata");
    let h: Header = serde_json::from_slice(&exe[end - n..end])?;
    let start = (end - n)
        .checked_sub(h.compressed)
        .context("Invalid payload length")?;
    ensure!(
        start > 0 && h.size <= MAX_SETUP && h.version == env!("CARGO_PKG_VERSION"),
        "Invalid application payload"
    );
    let compressed = &exe[start..end - n];
    let mut app = Vec::new();
    match h.format.as_str() {
        #[cfg(feature = "archive")]
        "7z" => {
            use sevenz_rust2::{ArchiveReader, Password};
            let mut archive = ArchiveReader::new(Cursor::new(compressed), Password::empty())?;
            ensure!(
                archive.archive().files.len() == 1
                    && archive.archive().files[0].name() == "zeuxis.exe"
                    && archive.archive().files[0].size() == h.size as u64,
                "Unexpected archive entry"
            );
            archive.for_each_entries(|_, reader| {
                reader.take(h.size as u64 + 1).read_to_end(&mut app)?;
                Ok(true)
            })?;
        }
        #[cfg(feature = "br")]
        "br" => {
            brotli_decompressor::Decompressor::new(Cursor::new(compressed), 8192)
                .take(h.size as u64 + 1)
                .read_to_end(&mut app)?;
        }
        #[cfg(feature = "zst")]
        "zst" => {
            zstd::stream::Decoder::new(Cursor::new(compressed))?
                .take(h.size as u64 + 1)
                .read_to_end(&mut app)?;
        }
        _ => bail!("Unsupported installer compression"),
    }
    ensure!(
        app.len() == h.size && sha256(&app) == h.sha256,
        "Damaged installer payload"
    );
    Ok(Payload {
        stub: &exe[..start],
        app,
    })
}
