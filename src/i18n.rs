// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::settings::Language;
use std::{ptr::null_mut, sync::Once};
use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

fn initialize() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        mf2::native::install(&crate::CORPUS);
        mf2::native::set_bidi(mf2::BidiStrategy::Default);
    });
}

fn match_preferred<'a>(languages: impl IntoIterator<Item = &'a str>) -> &'static str {
    languages
        .into_iter()
        .find_map(|tag| {
            let language = tag.split('-').next()?;
            if language.eq_ignore_ascii_case("sv") {
                Some("sv")
            } else if language.eq_ignore_ascii_case("en") {
                Some("en")
            } else {
                None
            }
        })
        .unwrap_or("en")
}

fn system_language() -> &'static str {
    let (mut count, mut len) = (0, 0);
    unsafe {
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, null_mut(), &mut len) == 0 {
            return "en";
        }
        let mut names = vec![0u16; len as usize];
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, names.as_mut_ptr(), &mut len)
            == 0
        {
            return "en";
        }
        let tags = names
            .split(|&unit| unit == 0)
            .take(count as usize)
            .map(String::from_utf16_lossy)
            .collect::<Vec<_>>();
        match_preferred(tags.iter().map(String::as_str))
    }
}

pub fn set_language(preference: Language) {
    initialize();
    let locale = match preference {
        Language::System => system_language(),
        Language::English => "en",
        Language::Swedish => "sv",
    };
    mf2::native::set_locale(locale).expect("embedded locale is missing");
}

include!(concat!(env!("OUT_DIR"), "/labels.rs"));

pub fn tr(source: &str) -> String {
    initialize();
    translate_label(source)
}

pub fn pointer(x: i32, y: i32) -> String {
    initialize();
    crate::tr!("message.pointer", x = x, y = y).to_string()
}

pub fn dated_preview() -> String {
    initialize();
    crate::tr!("message.dated-preview", when = std::time::SystemTime::now()).to_string()
}

pub fn dimensions(width: usize, height: usize) -> String {
    initialize();
    crate::tr!(
        "message.dimensions",
        width = width as i64,
        height = height as i64
    )
    .to_string()
}

pub fn saved_count(count: usize) -> String {
    initialize();
    crate::tr!("message.saved-count", count = count as i64).to_string()
}

pub fn signal_info(bits: u32, encoding: &str, space: i32) -> String {
    initialize();
    let encoding = tr(encoding);
    crate::tr!(
        "message.display-signal",
        bits = i64::from(bits),
        encoding = encoding.as_str(),
        space = i64::from(space)
    )
    .to_string()
}

pub fn display_info(
    name: &str,
    bounds: crate::frame::Rect,
    signal: &str,
    format: &str,
    icc: usize,
) -> String {
    initialize();
    crate::tr!(
        "message.display-info",
        name = name,
        x = bounds.x,
        y = bounds.y,
        width = bounds.width() as i64,
        height = bounds.height() as i64,
        signal = signal,
        format = format,
        bytes = icc as i64
    )
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_windows_languages_and_catalog_fallback() {
        assert_eq!(match_preferred(["fi", "sv-FI", "en-US"]), "sv");
        assert_eq!(match_preferred(["en-CA", "sv-SE"]), "en");
        assert_eq!(match_preferred(["zh-Hans"]), "en");
        initialize();
        mf2::native::with_locale(&crate::CORPUS, "sv", || {
            assert_eq!(tr("File naming"), "Filnamn");
            assert!(dimensions(123, 45).contains("123"));
            assert_eq!(saved_count(1), "En fil sparades.");
            assert!(saved_count(3).contains("filer sparades"));
            assert!(dated_preview().starts_with("Förhandsvisning av filnamn för "));
            assert!(tr("Unknown filename token: windoww").contains("windoww"));
        })
        .unwrap();
        mf2::native::with_locale(&crate::CORPUS, "en", || {
            assert_eq!(tr("File naming"), "File naming");
        })
        .unwrap();
    }
}
