// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::Result;
use std::{fs, process::Command};
use zeuxis_distribution::{MANIFEST, Manifest, SETUP, SIGNATURE};

#[test]
fn signed_sidecars_round_trip_with_updater() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let tool = env!("CARGO_BIN_EXE_zeuxis-pack");
    let key = dir.path().join("release.key");
    let generated = Command::new(tool).arg("keygen").arg(&key).output()?;
    assert!(generated.status.success());
    let printed = String::from_utf8(generated.stdout)?;
    let public = printed.trim().strip_prefix("Public key: ").unwrap();
    let bytes = b"Zeuxis test release";
    fs::write(dir.path().join(SETUP), bytes)?;
    let signed = Command::new(tool)
        .arg("sign")
        .arg(dir.path())
        .env("ZEUXIS_SIGNING_KEY", fs::read_to_string(&key)?)
        .env("ZEUXIS_UPDATE_PUBLIC_KEY", public)
        .status()?;
    assert!(signed.success());
    let raw = fs::read(dir.path().join(MANIFEST))?;
    let sig = fs::read(dir.path().join(SIGNATURE))?;
    let m = Manifest::verify(
        zeuxis_distribution::NATIVE,
        &raw,
        &sig,
        public,
        &env!("CARGO_PKG_VERSION").parse()?,
    )?;
    m.verify_file(bytes)?;
    assert!(m.verify_file(b"damaged").is_err());
    assert!(
        Manifest::verify(
            zeuxis_distribution::NATIVE,
            &raw,
            &sig,
            public,
            &"8.0.0".parse()?
        )
        .is_err()
    );
    Ok(())
}
