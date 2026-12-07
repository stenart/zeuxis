// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#[path = "../../build_support/changelog.rs"]
mod changelog;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use std::{
    env, fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use zeuxis_distribution::{
    ARM64, MANIFEST, Manifest, NATIVE, SETUP, SIGNATURE, Target, X64, sha256,
};

fn checked(c: &mut Command) -> Result<()> {
    ensure!(
        c.status()
            .with_context(|| format!("Starting {c:?}"))?
            .success(),
        "{c:?} failed"
    );
    Ok(())
}
fn seven() -> Command {
    Command::new(env::var_os("SEVENZIP").unwrap_or_else(|| "7z".into()))
}
struct Candidate {
    label: &'static str,
    format: &'static str,
    feature: &'static str,
    data: Vec<u8>,
}
fn archive(app: &Path, scratch: &Path, filter: &'static str) -> Result<Candidate> {
    let output = scratch.join(format!("{filter}.7z"));
    let mut cmd = seven();
    cmd.args([
        "a", "-t7z", "-mx=9", "-mmt=1", "-mtm=off", "-mtc=off", "-mta=off",
    ]);
    if filter == "BCJ2" {
        cmd.args([
            "-m0=BCJ2",
            "-m1=LZMA2:d=16m:fb=273",
            "-m2=LZMA:d=1m:lc=0:lp=2",
            "-m3=LZMA:d=1m:lc=0:lp=2",
            "-mb0:1",
            "-mb0s1:2",
            "-mb0s2:3",
        ]);
    } else {
        cmd.arg(format!("-m0={filter}"))
            .arg("-m1=LZMA2:d=16m:fb=273");
    }
    checked(cmd.arg(&output).arg(app))?;
    let decoded = seven().args(["x", "-so"]).arg(&output).output()?;
    ensure!(
        decoded.status.success() && decoded.stdout == fs::read(app)?,
        "{filter} + LZMA2 round trip failed"
    );
    Ok(Candidate {
        label: filter,
        format: "7z",
        feature: "archive",
        data: fs::read(output)?,
    })
}
fn package() -> Result<()> {
    let triple = NATIVE.triple;
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let metadata = Command::new(&cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()?;
    ensure!(metadata.status.success(), "Cargo metadata failed");
    let m: serde_json::Value = serde_json::from_slice(&metadata.stdout)?;
    let target = PathBuf::from(
        m["target_directory"]
            .as_str()
            .context("Missing target directory")?,
    );
    let build = |pkg: &str| {
        let mut c = Command::new(&cargo);
        c.args([
            "build",
            "--release",
            "--locked",
            "--target",
            triple,
            "-p",
            pkg,
        ]);
        c
    };
    checked(&mut build("zeuxis"))?;
    let bin = target.join(triple).join("release");
    let app = bin.join("zeuxis.exe");
    let bytes = fs::read(&app)?;
    verify_machine(&bytes, NATIVE)?;
    let temp = tempfile::tempdir_in(&target)?;
    let filters: &[&str] = if cfg!(target_arch = "aarch64") {
        &["ARM64"]
    } else {
        &["BCJ2", "BCJ"]
    };
    let mut candidates = Vec::new();
    for filter in filters {
        candidates.push(archive(&app, temp.path(), filter)?);
    }
    let mut br = Vec::new();
    {
        let mut enc = brotli::CompressorWriter::new(&mut br, 65536, 11, 24);
        enc.write_all(&bytes)?;
    }
    let mut decoded = Vec::new();
    brotli::Decompressor::new(Cursor::new(&br), 65536).read_to_end(&mut decoded)?;
    ensure!(decoded == bytes, "Brotli round trip failed");
    candidates.push(Candidate {
        label: "Brotli 11",
        feature: "br",
        format: "br",
        data: br,
    });
    let zst = zstd::stream::encode_all(Cursor::new(&bytes), 22)?;
    ensure!(
        zstd::stream::decode_all(Cursor::new(&zst))? == bytes,
        "Zstandard round trip failed"
    );
    candidates.push(Candidate {
        label: "Zstandard 22",
        feature: "zst",
        format: "zst",
        data: zst,
    });
    for c in &candidates {
        println!("{}  {} bytes", c.label, c.data.len());
    }
    let best = candidates.into_iter().min_by_key(|c| c.data.len()).unwrap();
    checked(build("zeuxis-installer").args(["--no-default-features", "--features", best.feature]))?;
    let header = serde_json::to_vec(
        &serde_json::json!({"size":bytes.len(),"compressed":best.data.len(),"format":best.format,"sha256":sha256(&bytes),"version":env!("CARGO_PKG_VERSION")}),
    )?;
    let out = target.join("dist");
    fs::create_dir_all(&out)?;
    let path = out.join(SETUP);
    let mut file = tempfile::NamedTempFile::new_in(&out)?;
    let stub = fs::read(bin.join("zeuxis-setup.exe"))?;
    verify_machine(&stub, NATIVE)?;
    file.write_all(&stub)?;
    file.write_all(&best.data)?;
    file.write_all(&header)?;
    file.write_all(&(header.len() as u32).to_le_bytes())?;
    file.write_all(b"ZEUXIS01")?;
    file.persist(&path)?;
    checked(Command::new(&path).arg("--verify"))?;
    for sidecar in [MANIFEST, SIGNATURE] {
        let p = out.join(sidecar);
        if p.exists() {
            fs::remove_file(p)?;
        }
    }
    println!(
        "{}  {} bytes  ({})",
        path.display(),
        fs::metadata(&path)?.len(),
        best.label
    );
    Ok(())
}
fn verify_machine(bytes: &[u8], target: Target) -> Result<()> {
    ensure!(bytes.starts_with(b"MZ"), "Missing DOS header");
    let offset =
        u32::from_le_bytes(bytes.get(60..64).context("Missing PE offset")?.try_into()?) as usize;
    let header = bytes.get(offset..).context("Invalid PE offset")?;
    ensure!(
        header.starts_with(b"PE\0\0") && header.get(4..6) == Some(&target.machine.to_le_bytes()),
        "Executable does not match {}",
        target.triple
    );
    Ok(())
}

fn target_for(arch: &str) -> Result<Target> {
    match arch {
        "x64" => Ok(X64),
        "arm64" => Ok(ARM64),
        _ => bail!("Unknown architecture {arch}"),
    }
}
fn verify_dist(dir: &Path, target: Target) -> Result<()> {
    let manifest = Manifest::verify(
        target,
        &fs::read(dir.join(target.manifest))?,
        &fs::read(dir.join(target.signature))?,
        &env::var("ZEUXIS_UPDATE_PUBLIC_KEY")?,
        &env!("CARGO_PKG_VERSION").parse()?,
    )?;
    let bytes = fs::read(dir.join(target.setup))?;
    manifest.verify_file(&bytes)?;
    verify_machine(&bytes, target)
}
fn sign(dir: &Path, target: Target) -> Result<()> {
    let der = STANDARD.decode(
        env::var("ZEUXIS_SIGNING_KEY")
            .context("Missing base64 PKCS#8 signing key")?
            .trim(),
    )?;
    let key =
        Ed25519KeyPair::from_pkcs8(&der).map_err(|_| anyhow::anyhow!("Invalid signing key"))?;
    let public = STANDARD.encode(key.public_key().as_ref());
    ensure!(
        env::var("ZEUXIS_UPDATE_PUBLIC_KEY")?.trim() == public,
        "Release key mismatch"
    );
    let bytes = fs::read(dir.join(target.setup))?;
    let manifest = Manifest::new(target, env!("CARGO_PKG_VERSION").parse()?, &bytes);
    let body = serde_json::to_vec_pretty(&manifest)?;
    let sig = key.sign(&body);
    Manifest::verify(target, &body, sig.as_ref(), &public, &manifest.version)?
        .verify_file(&bytes)?;
    fs::write(dir.join(target.manifest), body)?;
    fs::write(dir.join(target.signature), sig.as_ref())?;
    Ok(())
}
fn print_changelog(current_only: bool) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for release in changelog::generate(Path::new("."), current)? {
        if current_only && release.version != current {
            continue;
        }
        let title = if release.version == "Unreleased" {
            release.version
        } else {
            format!("Zeuxis {}", release.version)
        };
        writeln!(out, "## {title}\n")?;
        if release.changes.is_empty() {
            writeln!(out, "No changes recorded for this release.")?;
        }
        for subject in release.changes {
            // Commit subjects are plain text, including brackets, HTML and backticks.
            write!(out, "- ")?;
            for c in subject.chars() {
                if c.is_ascii_punctuation() {
                    write!(out, "\\")?;
                }
                write!(out, "{c}")?;
            }
            writeln!(out)?;
        }
        writeln!(out)?;
    }
    Ok(out.flush()?)
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => package(),
        [op] if op == "changelog" => print_changelog(false),
        [op, scope] if op == "changelog" && scope == "--current" => print_changelog(true),
        [op, path] if op == "sign" => sign(Path::new(path), NATIVE),
        [op, path, arch] if op == "sign" => sign(Path::new(path), target_for(arch)?),
        [op, path, arch] if op == "verify" => verify_dist(Path::new(path), target_for(arch)?),
        [op, path] if op == "keygen" => {
            let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .map_err(|_| anyhow::anyhow!("Could not generate key"))?;
            let key = Ed25519KeyPair::from_pkcs8(der.as_ref()).unwrap();
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)?;
            f.write_all(STANDARD.encode(der.as_ref()).as_bytes())?;
            f.sync_all()?;
            println!("Public key: {}", STANDARD.encode(key.public_key().as_ref()));
            Ok(())
        }
        _ => bail!(
            "Usage: zeuxis-pack [changelog [--current] | keygen <new-private-file> | sign <dist-directory> [x64|arm64] | verify <dist-directory> <x64|arm64>]"
        ),
    }
}
