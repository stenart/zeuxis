// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Result, ensure};
use std::{path::Path, process::Command};

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "tag.gpgSign=false",
        ])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
fn notes(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_zeuxis-pack"))
        .current_dir(dir)
        .arg("changelog")
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.replace("\r\n", "\n"))
}

#[test]
fn first_release_tagged_ranges_and_unreleased_work() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let current = env!("CARGO_PKG_VERSION");
    git(dir, &["init", "-b", "main"])?;
    git(dir, &["commit", "--allow-empty", "-m", "First capture"])?;
    assert_eq!(
        notes(dir, &["--current"])?,
        format!("## Zeuxis {current}\n\n- First capture\n\n")
    );
    git(dir, &["tag", "v0.0.0"])?;
    git(dir, &["switch", "-c", "topic"])?;
    git(dir, &["commit", "--allow-empty", "-m", "Ändra [färg]"])?;
    git(dir, &["tag", "v0.0.1-rc.1"])?;
    git(dir, &["switch", "main"])?;
    git(dir, &["merge", "--no-ff", "topic", "-m", "Merge topic"])?;
    git(
        dir,
        &["tag", "-a", &format!("v{current}"), "-m", "Published"],
    )?;
    let published = notes(dir, &["--current"])?;
    assert_eq!(
        published,
        format!("## Zeuxis {current}\n\n- Ändra \\[färg\\]\n\n")
    );
    git(dir, &["commit", "--allow-empty", "-m", "Next change"])?;
    assert_eq!(notes(dir, &["--current"])?, published);
    assert_eq!(
        notes(dir, &[])?,
        format!(
            "## Unreleased\n\n- Next change\n\n{published}## Zeuxis 0.0.0\n\n- First capture\n\n"
        )
    );
    Ok(())
}
