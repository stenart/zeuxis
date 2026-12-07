// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::Settings;
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    process::Command,
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};
use zeuxis_distribution::{Interval, MANIFEST, Manifest, SETUP, SIGNATURE};
pub const WAKE: u32 = WM_APP + 80;
pub const TIMER: usize = 82;
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = env!("ZEUXIS_UPDATE_REPO");
const KEY: &str = env!("ZEUXIS_UPDATE_KEY");

pub fn configured() -> bool {
    !REPO.is_empty() && !KEY.is_empty()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub version: Version,
    tag: String,
}
impl Offer {
    fn parse(tag: &str, current: &Version) -> Option<Self> {
        let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
        (version.pre.is_empty() && version.cmp_precedence(current).is_gt()).then(|| Self {
            version,
            tag: tag.into(),
        })
    }
    fn valid(&self) -> bool {
        Self::parse(&self.tag, &Version::parse(CURRENT).unwrap()).as_ref() == Some(self)
    }
    pub fn label(&self) -> String {
        let v = self.version.to_string();
        crate::tr!("message.update-menu", version = v.as_str()).to_string()
    }
    pub fn description(&self) -> String {
        let v = self.version.to_string();
        crate::tr!(
            "message.update-available",
            version = v.as_str(),
            current = CURRENT
        )
        .to_string()
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Cache {
    last: u64,
    retry: u64,
    offer: Option<Offer>,
    announced: Option<Version>,
}
impl Cache {
    fn due(&self, now: u64, interval: Interval) -> bool {
        now >= self.retry
            && (self.last == 0 || now < self.last || now - self.last >= interval.seconds())
    }
    fn save(&self) -> Result<()> {
        crate::settings::publish(
            &Settings::local_dir()?.join("updates.json"),
            &serde_json::to_vec(self)?,
            true,
        )
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
struct Http(ureq::Agent);
impl Http {
    fn new() -> Self {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(120)))
            .https_only(true)
            .http_status_as_error(false)
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build();
        Self(config.new_agent())
    }
    fn get(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        Ok(self
            .0
            .get(url)
            .header("User-Agent", concat!("Zeuxis/", env!("CARGO_PKG_VERSION")))
            .call()?)
    }
    fn bytes(&self, url: &str, max: usize) -> Result<Vec<u8>> {
        let mut res = self.get(url)?;
        ensure!(
            res.status().is_success(),
            "Download returned HTTP {}",
            res.status()
        );
        let mut bytes = vec![];
        res.body_mut()
            .as_reader()
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= max, "Release asset exceeds expected size");
        Ok(bytes)
    }
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
}
fn check(http: &Http, url: &str) -> Result<Checked> {
    let mut res = http.get(url)?;
    let header = |name: &str| {
        res.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
    };
    let time = now();
    if res.status().as_u16() == 429 || res.status().as_u16() == 403 {
        return Ok(Checked::Retry(
            time.saturating_add(header("retry-after").unwrap_or(60))
                .max(header("x-ratelimit-reset").unwrap_or(0)),
        ));
    }
    if res.status().as_u16() == 404 {
        return Ok(Checked::Found(None));
    }
    ensure!(
        res.status().is_success(),
        "GitHub returned {}",
        res.status()
    );
    let bytes = res
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()?;
    let r: Release = serde_json::from_slice(&bytes)?;
    let complete = [MANIFEST, SETUP, SIGNATURE]
        .iter()
        .all(|name| r.assets.iter().any(|a| &a.name == name));
    let offer = if complete && !r.draft && !r.prerelease {
        Offer::parse(&r.tag_name, &Version::parse(CURRENT)?)
    } else {
        None
    };
    Ok(Checked::Found(offer))
}
enum Checked {
    Found(Option<Offer>),
    Retry(u64),
}
struct Download {
    manifest: Manifest,
    bytes: Vec<u8>,
}
fn download(http: &Http, base: &str, offer: &Offer, key: &str) -> Result<Download> {
    ensure!(offer.valid(), "Update is no longer eligible");
    let raw = http.bytes(&format!("{base}/{MANIFEST}"), 4096)?;
    let sig = http.bytes(&format!("{base}/{SIGNATURE}"), 64)?;
    let manifest = Manifest::verify(zeuxis_distribution::NATIVE, &raw, &sig, key, &offer.version)?;
    let bytes = http.bytes(&format!("{base}/{SETUP}"), manifest.size)?;
    manifest.verify_file(&bytes)?;
    Ok(Download { manifest, bytes })
}
enum Event {
    Check(Result<Checked>),
    File(Result<Download>),
}
pub struct Updates {
    eligible: bool,
    cache: Cache,
    worker: Option<mpsc::Receiver<Event>>,
    downloading: bool,
    ready: Option<Download>,
    hwnd: isize,
}
impl Updates {
    pub fn new(hwnd: HWND) -> Self {
        let eligible = configured() && zeuxis_distribution::managed();
        let mut cache: Cache = (|| {
            if !eligible {
                return None;
            }
            serde_json::from_slice(
                &fs::read(Settings::local_dir().ok()?.join("updates.json")).ok()?,
            )
            .ok()
        })()
        .unwrap_or_default();
        cache.offer = cache.offer.filter(Offer::valid);
        Self {
            eligible,
            cache,
            worker: None,
            downloading: false,
            ready: None,
            hwnd: hwnd as isize,
        }
    }
    #[cfg(test)]
    pub fn fixture(hwnd: HWND, signal: std::path::PathBuf) -> Self {
        let mut updates = Self::new(hwnd);
        updates.eligible = true;
        updates.cache = Cache {
            last: now(),
            ..Cache::default()
        };
        updates.spawn(move || {
            let start = std::time::Instant::now();
            while !signal.exists() && start.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(30));
            }
            Event::Check(Ok(Checked::Found(Offer::parse(
                "v9.1.0",
                &Version::parse(CURRENT).unwrap(),
            ))))
        });
        updates
    }
    pub fn active(&self, s: &Settings) -> bool {
        self.eligible && s.auto_update
    }
    pub fn offer(&self, s: &Settings) -> Option<&Offer> {
        self.active(s)
            .then_some(self.cache.offer.as_ref())
            .flatten()
    }
    fn spawn(&mut self, work: impl FnOnce() -> Event + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        let hwnd = self.hwnd;
        std::thread::spawn(move || {
            if tx.send(work()).is_ok() {
                unsafe {
                    PostMessageW(hwnd as _, WAKE, 0, 0);
                }
            }
        });
    }
    pub fn tick(&mut self, s: &Settings) -> Result<()> {
        if !self.active(s) {
            self.worker = None;
            self.downloading = false;
            self.ready = None;
            return Ok(());
        }
        let time = now();
        if let Some(event) = self.worker.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.worker = None;
            match event {
                Event::Check(result) => {
                    match result {
                        Ok(Checked::Found(offer)) => {
                            self.cache.last = time;
                            self.cache.retry = 0;
                            self.cache.offer = offer;
                        }
                        Ok(Checked::Retry(t)) => self.cache.retry = t,
                        Err(_) => self.cache.retry = time + 900,
                    }
                    self.cache.save()?;
                }
                Event::File(result) => {
                    self.downloading = false;
                    self.ready = Some(result?);
                }
            }
        }
        if self.worker.is_none() && self.ready.is_none() && self.cache.due(time, s.update_interval)
        {
            self.spawn(|| {
                Event::Check(check(
                    &Http::new(),
                    &format!("https://api.github.com/repos/{REPO}/releases/latest"),
                ))
            });
        }
        Ok(())
    }
    pub fn announcement(&mut self, s: &Settings) -> Option<Offer> {
        let offer = self.offer(s)?.clone();
        if self.cache.announced.as_ref() == Some(&offer.version) {
            return None;
        }
        self.cache.announced = Some(offer.version.clone());
        let _ = self.cache.save();
        Some(offer)
    }
    pub fn accept(&mut self, offer: Offer) {
        if self.ready.is_none() && !self.downloading {
            self.downloading = true;
            self.spawn(move || {
                Event::File(download(
                    &Http::new(),
                    &format!("https://github.com/{REPO}/releases/download/{}", offer.tag),
                    &offer,
                    KEY,
                ))
            });
        }
    }
    pub fn pending(&self) -> bool {
        self.downloading || self.ready.is_some()
    }
    pub fn ready(&self) -> bool {
        self.ready.is_some()
    }
    pub fn launch(&mut self, settings_only: bool) -> Result<()> {
        let d = self.ready.take().context("No verified update")?;
        let local = zeuxis_distribution::local_dir()?;
        fs::create_dir_all(&local)?;
        let path = local.join("Zeuxis-Update.exe");
        let mut temp = tempfile::NamedTempFile::new_in(local)?;
        temp.write_all(&d.bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(&path)?;
        let result = (|| -> Result<()> {
            let mut file = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&path)?;
            let mut bytes = vec![];
            file.read_to_end(&mut bytes)?;
            d.manifest.verify_file(&bytes)?;
            Command::new(Path::new(&path))
                .args([
                    "--update",
                    if settings_only { "settings" } else { "tray" },
                    &std::process::id().to_string(),
                ])
                .spawn()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }
}

#[cfg(test)]
mod tests;
