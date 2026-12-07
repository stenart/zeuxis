// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    frame::{Frame, Rect},
    settings::{self, Settings, TimeSeparator},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{
    DateTime, FixedOffset, Local, SecondsFormat, Utc,
    format::{Item, StrftimeItems},
};
use std::{
    ffi::{CStr, OsString},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};

pub const DEFAULT: &str = "Zeuxis-{date}-{time}";

fn iana_zone(key: &[u16], territory: Option<&CStr>) -> Option<String> {
    use windows_sys::Win32::Globalization::{U_ZERO_ERROR, ucal_getTimeZoneIDForWindowsID};

    let mut zone = [0u16; 128];
    let mut status = U_ZERO_ERROR;
    let size = unsafe {
        ucal_getTimeZoneIDForWindowsID(
            key.as_ptr(),
            key.len().try_into().ok()?,
            territory.map_or(std::ptr::null(), |id| id.as_ptr().cast()),
            zone.as_mut_ptr(),
            zone.len() as i32,
            &mut status,
        )
    };
    if size <= 0 || status > U_ZERO_ERROR {
        return None;
    }
    String::from_utf16(zone.get(..size as usize)?).ok()
}

fn local_zone() -> Option<String> {
    use windows_sys::Win32::{
        Globalization::GetUserDefaultGeoName,
        System::Time::{
            DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation, TIME_ZONE_ID_INVALID,
        },
    };
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    if unsafe { GetDynamicTimeZoneInformation(&mut info) } == TIME_ZONE_ID_INVALID {
        return None;
    }
    let key = info.TimeZoneKeyName.split(|&u| u == 0).next()?;
    // A Windows zone groups several IANA locations. The user's territory
    // disambiguates, for example, Stockholm and Berlin within W. Europe.
    let mut geo = [0u16; 4]; // ISO alpha-2 or M49, including NUL
    if unsafe { GetUserDefaultGeoName(geo.as_mut_ptr(), geo.len() as i32) } == 0 {
        return iana_zone(key, None);
    }
    let ascii = geo.map(|unit| unit as u8);
    iana_zone(key, CStr::from_bytes_until_nul(&ascii).ok())
}

pub struct CaptureName {
    time: DateTime<FixedOffset>,
    zone: Option<String>,
    separator: TimeSeparator,
    pub mode: String,
    pub window: String,
    pub app: String,
    pub monitors: Vec<(Rect, String)>,
    counter: u64,
}

impl CaptureName {
    pub fn new(mode: &str, separator: TimeSeparator, template: &str) -> Self {
        let time = Local::now().fixed_offset();
        let zone = if template.contains("{zone}") {
            local_zone()
        } else {
            None
        };
        Self::at(mode, separator, time, zone)
    }
    fn at(
        mode: &str,
        separator: TimeSeparator,
        time: DateTime<FixedOffset>,
        zone: Option<String>,
    ) -> Self {
        Self {
            time,
            zone,
            separator,
            mode: mode.into(),
            window: String::new(),
            app: String::new(),
            monitors: vec![],
            counter: 1,
        }
    }
    pub fn identify_window(&mut self, raw: isize) {
        use windows_sys::Win32::{
            Foundation::CloseHandle, System::Threading::*, UI::WindowsAndMessaging::*,
        };
        unsafe {
            let h = raw as _;
            let mut title = vec![0u16; GetWindowTextLengthW(h).max(0) as usize + 1];
            let n = GetWindowTextW(h, title.as_mut_ptr(), title.len() as _) as usize;
            self.window = String::from_utf16_lossy(&title[..n]);
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !proc.is_null() {
                let mut value = vec![0u16; 32768];
                let mut len = value.len() as u32;
                if QueryFullProcessImageNameW(proc, 0, value.as_mut_ptr(), &mut len) != 0 {
                    self.app = Path::new(&OsString::from_wide(&value[..len as usize]))
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into();
                }
                CloseHandle(proc);
            }
        }
    }
    pub fn reserve_counter(&mut self, template: &str) -> Result<()> {
        if !template.contains("{counter}") {
            return Ok(());
        }
        let path = Settings::local_dir()?.join("capture-counter");
        std::fs::create_dir_all(path.parent().context("Missing settings directory")?)?;
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.lock()?;
        self.counter = match std::fs::read_to_string(&path) {
            Ok(value) => value
                .trim()
                .parse::<u64>()?
                .checked_add(1)
                .context("Capture counter exhausted")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 1,
            Err(e) => return Err(e.into()),
        };
        settings::publish(&path, self.counter.to_string().as_bytes(), true)
    }
    pub fn path(
        &self,
        template: &str,
        frame: &Frame,
        index: usize,
        count: usize,
        ext: &str,
        collision: u32,
    ) -> Result<PathBuf> {
        self.expand(template, frame.bounds, index, count, ext, collision)
    }
    fn expand(
        &self,
        template: &str,
        r: Rect,
        index: usize,
        count: usize,
        ext: &str,
        collision: u32,
    ) -> Result<PathBuf> {
        ensure!(
            !template.is_empty()
                && !ext.is_empty()
                && ext.bytes().all(|b| b.is_ascii_alphanumeric()),
            "Invalid filename template or extension"
        );
        let mut path = PathBuf::new();
        for component in template.split(['/', '\\']) {
            ensure!(
                !component.is_empty() && component != "." && component != "..",
                "Use relative filename components"
            );
            let mut rest = component;
            let mut segment = String::new();
            while let Some(start) = rest.find('{') {
                literal(&rest[..start])?;
                segment.push_str(&rest[..start]);
                let (key, tail) = rest[start + 1..]
                    .split_once('}')
                    .context("Unclosed filename token")?;
                let (key, format) = key
                    .split_once(':')
                    .map_or((key, None), |(k, f)| (k, Some(f)));
                ensure!(
                    format.is_none() || matches!(key, "date" | "time"),
                    "Only date and time accept a pattern"
                );
                let value = match key {
                    "date" | "time" => {
                        let pattern = format.unwrap_or(match (key, self.separator) {
                            ("date", _) => "%Y-%m-%d",
                            (_, TimeSeparator::Dash) => "%H-%M-%S-%3f",
                            (_, TimeSeparator::Colon) => "%H:%M:%S%.3f",
                        });
                        let items = StrftimeItems::new(pattern);
                        ensure!(
                            !pattern.is_empty() && items.clone().all(|i| i != Item::Error),
                            "Invalid date or time pattern"
                        );
                        self.safe_time(&self.time.format_with_items(items).to_string())
                    }
                    "rfc3339" | "iso8601" => {
                        self.safe_time(&self.time.to_rfc3339_opts(SecondsFormat::Millis, true))
                    }
                    "zone" => self
                        .zone
                        .as_deref()
                        .context(
                            "Windows could not map the current time zone to an IANA identifier",
                        )?
                        .replace('/', "∕"),
                    "mode" => self.mode.clone(),
                    "window" => self.window.clone(),
                    "app" => self.app.clone(),
                    "width" => r.width().to_string(),
                    "height" => r.height().to_string(),
                    "counter" => self.counter.to_string(),
                    "display" => {
                        let mut monitors = self
                            .monitors
                            .iter()
                            .filter(|(bounds, _)| bounds.intersection(r).is_some());
                        match (monitors.next(), monitors.next()) {
                            (Some((_, name)), None) => name.trim_start_matches(r"\\.\").to_owned(),
                            (Some(_), Some(_)) => "Desktop".into(),
                            _ => format!("{}", index + 1),
                        }
                    }
                    _ => bail!("Unknown filename token: {key}"),
                };
                segment.push_str(&sanitize(&value));
                rest = tail;
            }
            literal(rest)?;
            segment.push_str(rest);
            ensure!(
                !segment.is_empty() && !segment.ends_with(['.', ' ']),
                "Filename components cannot end in a dot or space"
            );
            if reserved(&segment) {
                segment.insert(0, '_');
            }
            path.push(limit(&segment, 200));
        }
        let mut name = path.file_name().context("Missing filename")?.to_owned();
        if count > 1 && !template.contains("{display}") {
            name.push(format!("-display-{}", index + 1));
        }
        if collision > 0 {
            name.push(format!("-{collision}"));
        }
        name.push(format!(".{ext}"));
        path.set_file_name(name);
        Ok(path)
    }
    fn safe_time(&self, formatted: &str) -> String {
        formatted.replace(
            ':',
            match self.separator {
                TimeSeparator::Dash => "-",
                TimeSeparator::Colon => "꞉",
            },
        )
    }
}
fn limit(text: &str, n: usize) -> &str {
    let mut units = 0;
    for (pos, c) in text.char_indices() {
        units += c.len_utf16();
        if units > n {
            return &text[..pos];
        }
    }
    text
}
fn invalid(c: char) -> bool {
    c.is_control() || "<>:\"/\\|?*".contains(c)
}
fn literal(s: &str) -> Result<()> {
    ensure!(
        !s.chars().any(|c| invalid(c) || c == '}'),
        "Invalid character in filename template"
    );
    Ok(())
}
fn reserved(s: &str) -> bool {
    let base = s
        .split('.')
        .next()
        .unwrap_or(s)
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(p).is_some_and(|d| {
            matches!(
                d,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}
fn sanitize(value: &str) -> String {
    let safe: String = value
        .chars()
        .map(|c| if invalid(c) { '_' } else { c })
        .collect();
    let safe = safe.trim_matches(['.', ' ']);
    if safe.is_empty() {
        "_".into()
    } else {
        safe.into()
    }
}
fn example(template: &str, mut job: CaptureName) -> Result<PathBuf> {
    job.window = "Color study".into();
    job.app = "Paint".into();
    job.expand(
        template,
        Rect {
            x: 0,
            y: 0,
            right: 1920,
            bottom: 1080,
        },
        0,
        1,
        "png",
        0,
    )
}
pub fn preview(template: &str, separator: TimeSeparator) -> Result<PathBuf> {
    example(template, CaptureName::new("window", separator, template))
}
pub fn validate(template: &str) -> Result<()> {
    // Syntax validation must work even on systems with a custom, unmapped zone.
    example(
        template,
        CaptureName::at(
            "window",
            TimeSeparator::Dash,
            DateTime::<Utc>::UNIX_EPOCH.fixed_offset(),
            Some("Etc/UTC".into()),
        ),
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXEL: Rect = Rect {
        x: 0,
        y: 0,
        right: 1,
        bottom: 1,
    };

    #[test]
    fn zoned_timestamps_keep_the_captured_offset_and_legal_separators() -> Result<()> {
        for (time, dash, colon) in [
            (
                "2026-10-25T02:05:09.001+02:00",
                "2026-10-25T02-05-09.001+02-00",
                "2026-10-25T02꞉05꞉09.001+02꞉00",
            ),
            (
                "2026-10-25T02:05:09.001+01:00",
                "2026-10-25T02-05-09.001+01-00",
                "2026-10-25T02꞉05꞉09.001+01꞉00",
            ),
            (
                "2026-01-05T22:19:06.000-03:30",
                "2026-01-05T22-19-06.000-03-30",
                "2026-01-05T22꞉19꞉06.000-03꞉30",
            ),
            (
                "2026-03-29T03:06:47.123Z",
                "2026-03-29T03-06-47.123Z",
                "2026-03-29T03꞉06꞉47.123Z",
            ),
        ] {
            for (style, expected) in [(TimeSeparator::Dash, dash), (TimeSeparator::Colon, colon)] {
                let job = CaptureName::at(
                    "window",
                    style,
                    DateTime::parse_from_rfc3339(time)?,
                    Some("Europe/Stockholm".into()),
                );
                for timestamp in ["{rfc3339}", "{iso8601}"] {
                    let template = format!("{{zone}}/{timestamp}");
                    let expected = Path::new("Europe∕Stockholm").join(expected);
                    for (retry, suffix) in [(0, ".jxl"), (1, "-1.jxl")] {
                        let mut name = expected.as_os_str().to_owned();
                        name.push(suffix);
                        assert_eq!(
                            job.expand(&template, PIXEL, 0, 1, "jxl", retry)?,
                            Path::new(&name)
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn time_patterns_preserve_existing_literal_separators() -> Result<()> {
        let time = DateTime::parse_from_rfc3339("2026-12-07T15:04:05.123+01:00")?;
        for (style, default, pattern) in [
            (
                TimeSeparator::Dash,
                "15-04-05-123.png",
                "15-04-05-123_+01-00.png",
            ),
            (
                TimeSeparator::Colon,
                "15꞉04꞉05.123.png",
                "15꞉04-05-123_+01꞉00.png",
            ),
        ] {
            let job = CaptureName::at("window", style, time, None);
            assert_eq!(
                job.expand("{time}", PIXEL, 0, 1, "png", 0)?,
                Path::new(default)
            );
            assert_eq!(
                job.expand("{time:%H:%M-%S-%3f_%:z}", PIXEL, 0, 1, "png", 0)?,
                Path::new(pattern)
            );
            assert!(job.expand("{zone}", PIXEL, 0, 1, "png", 0).is_err());
        }
        validate("{zone}/{rfc3339}")?;
        assert!(validate("{zone:%H}").is_err());
        Ok(())
    }

    #[test]
    fn windows_zone_mapping_uses_the_geographical_region_and_world_fallback() {
        let key: Vec<_> = "W. Europe Standard Time".encode_utf16().collect();
        assert_eq!(
            iana_zone(&key, Some(c"SE")).as_deref(),
            Some("Europe/Stockholm")
        );
        assert_eq!(iana_zone(&key, None).as_deref(), Some("Europe/Berlin"));
        assert_eq!(
            iana_zone(&key, Some(c"US")).as_deref(),
            Some("Europe/Berlin")
        );
        assert!(iana_zone(&"Custom Zone".encode_utf16().collect::<Vec<_>>(), None).is_none());
    }

    #[test]
    fn names_stay_under_destination_and_keep_the_real_extension() {
        let mut job = CaptureName::new("window", TimeSeparator::Dash, DEFAULT);
        job.window = r"..\aux:stream/?".into();
        let bounds = Rect {
            x: -100,
            y: 0,
            right: 0,
            bottom: 50,
        };
        let path = job
            .expand(
                "{date:%Y}/{window}-{width}x{height}",
                bounds,
                1,
                2,
                "jxl",
                1,
            )
            .unwrap();
        assert_eq!(path.components().count(), 2);
        assert!(
            path.to_str()
                .unwrap()
                .ends_with("_aux_stream__-100x50-display-2-1.jxl")
        );
        for t in [
            "../escape",
            r"X:\root",
            "//host/file",
            "{unknown}",
            "{date:%Q}",
            "name:stream",
            "{time",
            "a//b",
        ] {
            assert!(validate(t).is_err(), "{t}");
        }
        assert_eq!(
            preview("NUL.txt", TimeSeparator::Dash).unwrap(),
            PathBuf::from("_NUL.txt.png")
        );
    }
}
