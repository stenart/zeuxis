// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{collections::BTreeMap, env, fmt::Write as _, fs, path::PathBuf};

#[path = "build_support/about.rs"]
mod about;
#[path = "build_support/changelog.rs"]
mod changelog;

fn release_notes() {
    use std::{path::Path, process::Command};
    // Tags can change without moving HEAD, including in a linked worktree.
    for name in ["HEAD", "refs/tags", "packed-refs", "shallow"] {
        if let Ok(out) = Command::new("git")
            .args(["rev-parse", "--git-path", name])
            .output()
            && out.status.success()
        {
            let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    println!("cargo:rerun-if-env-changed=GITHUB_REF_TYPE");
    let version = env!("CARGO_PKG_VERSION");
    let releases = changelog::generate(Path::new("."), version).unwrap_or_else(|e| {
        if env::var("GITHUB_REF_TYPE").as_deref() == Ok("tag") {
            panic!("Cannot build tagged release without its changelog: {e:#}");
        }
        println!("cargo:warning=Release history unavailable: {e}");
        Vec::new()
    });
    let mut source = String::from("&[\n");
    for release in releases {
        writeln!(
            &mut source,
            "({:?}, &{:?}),",
            release.version, release.changes
        )
        .unwrap();
    }
    source.push(']');
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("changelog.rs"),
        source,
    )
    .unwrap();
}

fn translations() {
    mf2_build::run();
    let catalog = |language| -> BTreeMap<String, String> {
        let data = fs::read(format!("locales/{language}.json")).expect("read MF2 catalog");
        serde_json::from_slice(&data).expect("parse MF2 catalog")
    };
    let english = catalog("en");
    let swedish = catalog("sv");
    assert!(
        english.keys().eq(swedish.keys()),
        "English and Swedish catalogs have different IDs"
    );
    // Native controls use their English source labels. Keep that convenience while
    // resolving each catalog ID against mf2-build's checked manifest at compile time.
    let mut source = String::from("fn translate_label(label: &str) -> String {\nmatch label {\n");
    let mut dynamic = String::from("fn translate_detail(label: &str) -> Option<String> {\n");
    for (id, label) in english {
        if id.starts_with("failure.") {
            let (prefix, rest) = label.split_once("{$value}").expect("missing affected item");
            let separator = rest
                .strip_suffix("{$reason}")
                .expect("missing error detail");
            assert!(!prefix.is_empty() && !separator.is_empty());
            writeln!(&mut dynamic, "if let Some((value, reason)) = label.strip_prefix({prefix:?}).and_then(|s|s.split_once({separator:?})) {{ return Some(crate::tr!({id:?}, value = value, reason = reason).to_string()); }}").unwrap();
        } else if id.starts_with("detail.") {
            let (prefix, suffix) = label
                .split_once("{$value}")
                .expect("diagnostic needs one detail argument");
            assert!(!prefix.is_empty() && !suffix.contains("{$"));
            writeln!(&mut dynamic, "if let Some(value) = label.strip_prefix({prefix:?}).and_then(|s|s.strip_suffix({suffix:?})) {{ return Some(crate::tr!({id:?}, value = value).to_string()); }}").unwrap();
        } else if !id.starts_with("message.") {
            writeln!(&mut source, "{label:?} => crate::tr!({id:?}).to_string(),").unwrap();
        }
    }
    source.push_str("value => translate_detail(value).unwrap_or_else(||value.to_owned()),\n}\n}\n");
    source.push_str(&dynamic);
    source.push_str("None\n}\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("labels.rs"),
        source,
    )
    .unwrap();
}

fn sdk(variable: &str, tool: &str, header: &str) -> PathBuf {
    println!("cargo:rerun-if-env-changed={variable}");
    env::var_os(variable)
        .map(PathBuf::from)
        .into_iter()
        .chain(
            env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .filter(|dir| dir.join(tool).is_file())
                .filter_map(|dir| dir.parent().map(|p| p.to_owned())),
        )
        .find(|dir| dir.join("include").join(header).is_file())
        .unwrap_or_else(|| {
            panic!(
                "Set {variable} to the target architecture’s static SDK directory containing include/{header} and lib"
            )
        })
}

fn main() {
    release_notes();
    translations();
    println!("cargo:rerun-if-changed=native/zeuxis.ico");
    let mut resources = winresource::WindowsResource::new();
    if let Some(dir) = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .find(|p| p.join("rc.exe").is_file())
        && let Some(path) = dir.to_str()
    {
        resources.set_toolkit_path(path);
    }
    resources
        .set_icon("native/zeuxis.ico")
        .set("ProductName", "Zeuxis")
        .set("FileDescription", "Zeuxis screen capture")
        .compile()
        .expect("compile Zeuxis icon and version resource");
    println!("cargo:rerun-if-changed=native/zeuxis.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        std::path::absolute("native/zeuxis.manifest")
            .unwrap()
            .display()
    );
    let jxl = sdk("ZEUXIS_JXL_DIR", "cjxl.exe", "jxl/encode.h");
    let webp = sdk("ZEUXIS_WEBP_DIR", "cwebp.exe", "webp/encode.h");
    println!("cargo:rerun-if-changed=native/codecs.c");
    println!("cargo:rerun-if-changed=native/wic.c");
    cc::Build::new()
        .file("native/codecs.c")
        .file("native/wic.c")
        .include(jxl.join("include"))
        .include(webp.join("include"))
        .define("JXL_STATIC_DEFINE", None)
        .static_crt(true)
        .compile("zeuxis_codecs");
    about::generate(&jxl);
    for dir in [jxl, webp] {
        println!(
            "cargo:rustc-link-search=native={}",
            dir.join("lib").display()
        );
    }
    for lib in [
        "jxl",
        "jxl_cms",
        "hwy",
        "brotlienc",
        "brotlidec",
        "brotlicommon",
        "libwebpmux",
        "libwebp",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    for lib in ["windowscodecs", "ole32", "oleaut32", "uuid"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
