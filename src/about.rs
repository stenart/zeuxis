// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::Result;
use std::{io::Read, sync::OnceLock};
pub fn entries() -> Result<&'static [(String, String)]> {
    static LIST: OnceLock<Vec<(String, String)>> = OnceLock::new();
    if LIST.get().is_none() {
        let mut data = Vec::new();
        brotli_decompressor::Decompressor::new(
            &include_bytes!(concat!(env!("OUT_DIR"), "/notices.br"))[..],
            16384,
        )
        .read_to_end(&mut data)?;
        let _ = LIST.set(serde_json::from_slice(&data)?);
    }
    Ok(LIST.get().unwrap())
}
pub fn source() -> Option<String> {
    let repo = env!("ZEUXIS_UPDATE_REPO");
    let rev = env!("ZEUXIS_BUILD_REV");
    (!repo.is_empty() && matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("https://github.com/{repo}/tree/{rev}"))
}
pub fn info() -> String {
    unsafe extern "C" {
        fn JxlEncoderVersion() -> u32;
        fn WebPGetEncoderVersion() -> i32;
    }
    let (j, w) = unsafe { (JxlEncoderVersion(), WebPGetEncoderVersion()) };
    let t = crate::i18n::tr;
    format!(
        "Zeuxis {}\r\n{}  {}\r\n{}  {}\r\n{}  {}\r\n{}\r\nlibjxl {}.{}.{}  ·  libwebp {}.{}.{}",
        env!("CARGO_PKG_VERSION"),
        t("Revision"),
        env!("ZEUXIS_BUILD_REV"),
        t("Build date"),
        env!("ZEUXIS_BUILD_DATE"),
        t("Target"),
        env!("ZEUXIS_BUILD_TARGET"),
        env!("ZEUXIS_BUILD_RUSTC"),
        j / 1_000_000,
        (j / 1000) % 1000,
        j % 1000,
        w >> 16,
        (w >> 8) & 255,
        w & 255
    )
}
