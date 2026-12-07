// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};
fn output(program: &str, args: &[&str]) -> Option<String> {
    let result = Command::new(program).args(args).output().ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8(result.stdout).unwrap().trim().to_owned())
}
fn contents(path: &Path) -> String {
    println!("cargo:rerun-if-changed={}", path.display());
    String::from_utf8_lossy(&fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
        .into_owned()
}
fn notices(dir: &Path, files: &mut Vec<PathBuf>) {
    for item in fs::read_dir(dir).unwrap() {
        let item = item.unwrap();
        let path = item.path();
        let name = item.file_name().to_string_lossy().to_ascii_uppercase();
        if item.file_type().unwrap().is_dir() {
            notices(&path, files);
        } else if [
            "LICENSE",
            "LICENCE",
            "COPYING",
            "COPYRIGHT",
            "UNLICENSE",
            "NOTICE",
            "PATENTS",
        ]
        .iter()
        .any(|s| {
            name == *s
                || name.starts_with(&format!("{s}."))
                || name.starts_with(&format!("{s}-"))
                || name.starts_with(&format!("{s}_"))
        }) {
            files.push(path);
        }
    }
}
fn library_text(html: &str) -> String {
    let mut text = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => text.push(c),
            _ => {}
        }
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}
pub fn generate(jxl: &Path) {
    for path in [
        "Cargo.lock",
        "Cargo.toml",
        "installer/Cargo.toml",
        "distribution/Cargo.toml",
        "LICENSE",
        "build_support/notices",
        ".git/HEAD",
        ".git/packed-refs",
    ] {
        if Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(branch) = output("git", &["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = output("git", &["rev-parse", "--git-path", &branch])
    {
        println!("cargo:rerun-if-changed={path}");
    }
    for name in [
        "GITHUB_REPOSITORY",
        "ZEUXIS_RELEASE_REPO",
        "ZEUXIS_UPDATE_PUBLIC_KEY",
        "SOURCE_DATE_EPOCH",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let repo = env::var("ZEUXIS_RELEASE_REPO")
        .or_else(|_| env::var("GITHUB_REPOSITORY"))
        .unwrap_or_default();
    assert!(
        repo.is_empty()
            || (repo.split('/').count() == 2
                && repo.split('/').all(|v| !v.is_empty()
                    && v != "."
                    && v != ".."
                    && v.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c)))),
        "Invalid release repository"
    );
    let rustc = env::var("RUSTC").unwrap();
    let mut rev = output("git", &["rev-parse", "HEAD"]).unwrap_or_default();
    if !rev.is_empty() && output("git", &["status", "--porcelain"]).is_some_and(|s| !s.is_empty()) {
        rev.push_str(" (modified)");
    }
    for source in [
        "src",
        "native",
        "locales",
        "installer/src",
        "distribution/src",
        "packaging/src",
        "tests",
        "build_support",
        "packaging/Cargo.toml",
        "installer/build.rs",
        "installer/setup.rc",
    ] {
        println!("cargo:rerun-if-changed={source}");
    }
    let date = env::var("SOURCE_DATE_EPOCH")
        .ok()
        .map(|s| chrono::DateTime::from_timestamp(s.parse().unwrap(), 0).unwrap())
        .unwrap_or_else(chrono::Utc::now);
    for (key, value) in [
        ("BUILD_REV", rev),
        ("BUILD_TARGET", env::var("TARGET").unwrap()),
        ("BUILD_RUSTC", output(&rustc, &["--version"]).unwrap()),
        ("BUILD_DATE", date.format("%Y-%m-%d UTC").to_string()),
        ("UPDATE_REPO", repo),
        (
            "UPDATE_KEY",
            env::var("ZEUXIS_UPDATE_PUBLIC_KEY").unwrap_or_default(),
        ),
    ] {
        println!("cargo:rustc-env=ZEUXIS_{key}={value}");
    }
    let target = env::var("TARGET").unwrap();
    let cmd = Command::new(env::var_os("CARGO").unwrap())
        .args([
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            &target,
            "--all-features",
        ])
        .output()
        .unwrap();
    assert!(
        cmd.status.success(),
        "Resolve license inventory: {}",
        String::from_utf8_lossy(&cmd.stderr)
    );
    let graph: Value = serde_json::from_slice(&cmd.stdout).unwrap();
    let mut result = BTreeMap::new();
    result.insert(
        "Zeuxis · MPL-2.0".to_string(),
        contents(Path::new("LICENSE")),
    );
    let fallback = Path::new("build_support/notices");
    for pkg in graph["packages"].as_array().unwrap() {
        if pkg["source"].is_null() {
            continue;
        }
        let dir = Path::new(pkg["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap();
        let name = pkg["name"].as_str().unwrap();
        let mut files = Vec::new();
        notices(dir, &mut files);
        if let Some(file) = pkg["license_file"].as_str() {
            files.push(dir.join(file));
        }
        if files.is_empty() {
            files.extend(
                fs::read_dir(fallback)
                    .unwrap()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(&format!("{name}-"))
                    }),
            );
        }
        assert!(!files.is_empty(), "Missing notices for {name}");
        files.sort();
        files.dedup();
        let text = files
            .iter()
            .map(|p| {
                format!(
                    "{}\n\n{}",
                    p.strip_prefix(dir).unwrap_or(p).display(),
                    contents(p)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        result.insert(
            format!(
                "{name} {} · {}",
                pkg["version"].as_str().unwrap(),
                pkg["license"].as_str().unwrap_or("LICENSE")
            ),
            text,
        );
    }
    // The static SDK can fold additional third-party code into its libraries.
    let sdk_licenses = jxl.join("licenses");
    println!("cargo:rerun-if-changed={}", sdk_licenses.display());
    for file in fs::read_dir(&sdk_licenses)
        .expect("libjxl SDK licenses")
        .flatten()
    {
        let name = file.file_name().to_string_lossy().into_owned();
        if let Some(component) = name.strip_prefix("LICENSE.") {
            result.insert(format!("{component} (libjxl SDK)"), contents(&file.path()));
        }
    }
    result.insert(
        "libwebp / libwebpmux (native)".into(),
        format!(
            "{}\n\n{}",
            contents(&fallback.join("libwebp-COPYING")),
            contents(&fallback.join("libwebp-PATENTS"))
        ),
    );
    let docs =
        PathBuf::from(output(&rustc, &["--print", "sysroot"]).unwrap()).join("share/doc/rust");
    let rust = docs.join("COPYRIGHT-library.html");
    assert!(
        rust.is_file(),
        "Install the rust-docs toolchain component for the standard library's notices"
    );
    result.insert(
        "Rust standard library".into(),
        library_text(&contents(&rust)),
    );
    let mut entries: Vec<_> = result.into_iter().collect();
    let own = entries
        .iter()
        .position(|e| e.0.starts_with("Zeuxis ·"))
        .unwrap();
    entries.rotate_left(own);
    entries[1..].sort_by_cached_key(|e| e.0.to_lowercase());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("notices.br");
    let mut zip = brotli::CompressorWriter::new(fs::File::create(out).unwrap(), 65536, 9, 22);
    zip.write_all(&serde_json::to_vec(&entries).unwrap())
        .unwrap();
}
