// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Context, Result, ensure};
use semver::Version;
use std::{collections::HashMap, path::Path, process::Command};

pub struct Release {
    pub version: String,
    pub changes: Vec<String>,
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "log.showSignature=false",
            "-c",
            "i18n.logOutputEncoding=UTF-8",
        ])
        .args(args)
        .output()
        .context("Starting Git to read release history")?;
    ensure!(
        output.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn generate(root: &Path, current: &str) -> Result<Vec<Release>> {
    ensure!(
        root.join(".git").exists(),
        "No Git checkout at {}",
        root.display()
    );
    ensure!(
        git(root, &["rev-parse", "--is-shallow-repository"])?.trim() == "false",
        "Changelog generation needs the full Git history and release tags"
    );
    // Name releases on this branch's mainline. Walk the full graph inside each
    // range so that changes merged from topic branches appear exactly once.
    let mut tags = HashMap::<String, Vec<Version>>::new();
    let current_version = Version::parse(current)?;
    for row in git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)%09%(objectname)%09%(*objectname)",
            "refs/tags/v*",
        ],
    )?
    .lines()
    {
        let mut fields = row.split('\t');
        let name = fields.next().unwrap();
        let Some(version) = name.strip_prefix('v').and_then(|v| Version::parse(v).ok()) else {
            continue;
        };
        if version > current_version || !version.pre.is_empty() || !version.build.is_empty() {
            continue;
        }
        let object = fields.next().context("Missing tag object")?;
        let peeled = fields.next().unwrap_or_default();
        tags.entry(if peeled.is_empty() { object } else { peeled }.into())
            .or_default()
            .push(version);
    }
    let mainline = git(
        root,
        &["log", "--first-parent", "--format=%H", "HEAD", "--"],
    )?;
    let head = mainline
        .lines()
        .next()
        .context("No commits in this checkout")?;
    let mut boundaries = Vec::new();
    for commit in mainline.lines() {
        if let Some(mut versions) = tags.remove(commit) {
            versions.sort_unstable_by(|a, b| b.cmp(a));
            boundaries.extend(versions.into_iter().map(|v| (v.to_string(), commit)));
        }
    }
    match boundaries.first() {
        Some((version, commit)) if version == current => {
            if *commit != head {
                boundaries.insert(0, ("Unreleased".into(), head));
            }
        }
        _ => boundaries.insert(0, (current.into(), head)),
    }
    let mut releases = Vec::new();
    for (i, (version, commit)) in boundaries.iter().enumerate() {
        let range = boundaries.get(i + 1).map_or_else(
            || commit.to_string(),
            |(_, older)| format!("{older}..{commit}"),
        );
        let log = git(
            root,
            &[
                "log",
                "--no-merges",
                "--topo-order",
                "--format=%s",
                &range,
                "--",
            ],
        )?;
        let changes = log
            .lines()
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
            .collect();
        releases.push(Release {
            version: version.clone(),
            changes,
        });
    }
    Ok(releases)
}
