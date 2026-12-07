// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    settings::{TextSmoothing, wide},
    theme::Palette,
    typography::{Surface, format},
};
use windows::{
    Win32::Graphics::DirectWrite::*,
    core::{Result, w},
};
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

pub(super) struct Typography {
    surface: Surface,
    pub title: IDWriteTextFormat,
    pub filename: IDWriteTextFormat,
    pub detail: IDWriteTextFormat,
    pub action: IDWriteTextFormat,
    dpi: u32,
    smoothing: TextSmoothing,
}

impl Typography {
    pub fn new(dpi: u32, monitor: HMONITOR, pal: Palette) -> Result<Self> {
        let surface = Surface::new(dpi, monitor, pal.text_smoothing)?;
        let label = |size, flags, filename| {
            format(
                &surface.write,
                w!("Segoe UI Variable Text"),
                size,
                DWRITE_FONT_WEIGHT_NORMAL,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | flags,
                filename,
            )
        };
        Ok(Self {
            title: label(14., DT_LEFT, false)?,
            filename: label(16., DT_LEFT, true)?,
            detail: label(13., DT_LEFT, false)?,
            action: label(14., DT_CENTER, false)?,
            surface,
            dpi,
            smoothing: pal.text_smoothing,
        })
    }

    pub fn draw(
        &self,
        dc: HDC,
        mut bounds: RECT,
        text: &str,
        format: &IDWriteTextFormat,
        fg: u32,
        bg: u32,
    ) {
        if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
            return;
        }
        let text = wide(text);
        if self
            .surface
            .paint(dc, bounds, &text[..text.len() - 1], format, fg, bg)
            .is_ok()
        {
            return;
        }
        let dip = 96. / self.dpi as f32;
        unsafe {
            // Windows can invalidate a DC during a display-mode change.
            // Keep the action readable until the window rebuilds at its new DPI.
            let font = CreateFontW(
                -(format.GetFontSize() / dip).round() as i32,
                0,
                0,
                0,
                format.GetFontWeight().0,
                0,
                0,
                0,
                DEFAULT_CHARSET as _,
                0,
                0,
                self.smoothing.gdi_quality(),
                0,
                wide("Segoe UI").as_ptr(),
            );
            let old = SelectObject(dc, font);
            SetBkMode(dc, OPAQUE as _);
            SetBkColor(dc, bg);
            SetTextColor(dc, fg);
            let align = if format.GetTextAlignment() == DWRITE_TEXT_ALIGNMENT_CENTER {
                DT_CENTER
            } else {
                DT_LEFT
            };
            DrawTextW(
                dc,
                text.as_ptr(),
                -1,
                &mut bounds,
                DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | align,
            );
            SelectObject(dc, old);
            DeleteObject(font);
        }
    }
}
