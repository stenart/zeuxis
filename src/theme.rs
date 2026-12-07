// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::settings::{Settings, TextSmoothing, Theme};
use windows::{
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::System::WinRT::RoActivateInstance,
    core::{HSTRING, Interface, RuntimeName},
};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub text_smoothing: TextSmoothing,
    pub dark: bool,
    pub contrast: bool,
    pub background: u32,
    pub surface: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
}
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}
impl Palette {
    pub const LIGHT: Self = Self {
        text_smoothing: TextSmoothing::Grayscale,
        dark: false,
        contrast: false,
        background: rgb(250, 250, 250),
        surface: rgb(239, 241, 244),
        text: rgb(30, 32, 35),
        muted: rgb(86, 91, 98),
        accent: rgb(0, 94, 160),
    };
}
impl TextSmoothing {
    pub fn gdi_quality(self) -> u32 {
        match self {
            Self::Grayscale => ANTIALIASED_QUALITY.into(),
            Self::System => DEFAULT_QUALITY.into(),
        }
    }
}
pub fn palette(settings: &Settings) -> Palette {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as _,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        );
        if contrast.dwFlags & HCF_HIGHCONTRASTON != 0 {
            return Palette {
                text_smoothing: settings.text_smoothing,
                dark: false,
                contrast: true,
                background: GetSysColor(COLOR_WINDOW),
                surface: GetSysColor(COLOR_BTNFACE),
                text: GetSysColor(COLOR_WINDOWTEXT),
                muted: GetSysColor(COLOR_WINDOWTEXT),
                accent: GetSysColor(COLOR_HIGHLIGHT),
            };
        }
    }
    // A prior UI thread may already have torn down its WinRT apartment.
    // Ask WinRT to resolve the activation factory for the current one.
    let ui = unsafe { RoActivateInstance(&HSTRING::from(UISettings::NAME)) }
        .and_then(|instance| instance.cast::<UISettings>())
        .ok();
    let color = |kind| ui.as_ref().and_then(|u| u.GetColorValue(kind).ok());
    let dark = match settings.theme {
        Theme::Dark => true,
        Theme::Light => false,
        Theme::System => color(UIColorType::Background).is_some_and(|c| {
            u32::from(c.R) * 299 + u32::from(c.G) * 587 + u32::from(c.B) * 114 < 128000
        }),
    };
    let accent = color(if dark {
        UIColorType::AccentLight2
    } else {
        UIColorType::AccentDark1
    })
    .map(|c| rgb(c.R, c.G, c.B))
    .unwrap_or(Palette::LIGHT.accent);
    if dark {
        Palette {
            text_smoothing: settings.text_smoothing,
            dark,
            contrast: false,
            background: rgb(30, 31, 33),
            surface: rgb(44, 46, 49),
            text: rgb(248, 248, 248),
            muted: rgb(194, 198, 204),
            accent,
        }
    } else {
        Palette {
            text_smoothing: settings.text_smoothing,
            accent,
            ..Palette::LIGHT
        }
    }
}
