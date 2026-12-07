// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    frame::Rect,
    i18n::tr,
    settings::{TextSmoothing, wide},
    theme::Palette,
    winui::*,
};
use anyhow::{Result, ensure};
use std::{cell::Cell, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::{
        Controls::*, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::EnableWindow,
        WindowsAndMessaging::*,
    },
};

const LABELS: [&str; 5] = ["Screen", "All screens", "Window", "Area", "Cancel"];
const GLYPHS: [u16; 5] = [0xe7f4, 0xe8b3, 0xe8a7, 0xe7a8, 0xe711];

struct Font(HFONT);
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0 as _);
        }
    }
}
impl Font {
    fn new(face: &str, pixels: i32, smoothing: TextSmoothing) -> Result<Self> {
        let h = unsafe {
            CreateFontW(
                -pixels,
                0,
                0,
                0,
                FW_NORMAL as _,
                0,
                0,
                0,
                DEFAULT_CHARSET as _,
                0,
                0,
                smoothing.gdi_quality(),
                0,
                wide(face).as_ptr(),
            )
        };
        ensure!(!h.is_null(), "Cannot create toolbar font");
        Ok(Self(h))
    }
}
#[derive(Clone, Copy)]
struct Style {
    palette: Palette,
    mode: usize,
    glyphs: HFONT,
}
thread_local! { static STYLE: Cell<Option<Style>> = const { Cell::new(None) }; }

pub struct Toolbar {
    pub window: Window,
    font: Font,
    glyphs: Font,
    smoothing: TextSmoothing,
    bounds: Rect,
}
impl Toolbar {
    pub fn new(front: HWND, bounds: Rect, all: bool, palette: Palette) -> Result<Self> {
        let scale = unsafe { GetDpiForWindow(front).max(96) } as i32;
        let px = |n| n * scale / 96;
        let font = Font::new("Segoe UI Variable Text", px(14), palette.text_smoothing)?;
        let glyphs = Font::new("Segoe Fluent Icons", px(17), palette.text_smoothing)?;
        let bar = window(
            "Zeuxis.Tools",
            &tr("Capture mode"),
            WS_POPUP | WS_CLIPCHILDREN,
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
            [bounds.x, bounds.y, 1, 1],
            front,
        )?;
        super::prepare_popup(bar.0);
        cloak(bar.0, true)?;
        STYLE.set(Some(Style {
            palette,
            mode: 3,
            glyphs: glyphs.0,
        }));
        for i in 0..5 {
            let h = child(
                bar.0,
                "BUTTON",
                "",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                i + 1,
                [0, 0, 1, 1],
            )?;
            unsafe {
                SendMessageW(h, WM_SETFONT, font.0 as _, 0);
                if i == 1 && !all {
                    EnableWindow(h, 0);
                }
            }
        }
        let result = Self {
            window: bar,
            font,
            glyphs,
            smoothing: palette.text_smoothing,
            bounds,
        };
        result.labels();
        Ok(result)
    }
    pub fn show(&self) -> Result<()> {
        unsafe {
            // Child buttons paint only on a visible HWND. Keep its DWM visual
            // cloaked until each owner-drawn button has painted its first frame.
            ShowWindow(self.window.0, SW_SHOWNOACTIVATE);
            self.repaint();
            GdiFlush();
        }
        cloak(self.window.0, false)
    }
    fn repaint(&self) {
        unsafe {
            RedrawWindow(
                self.window.0,
                null_mut(),
                null_mut(),
                RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
        }
    }
    pub fn labels(&self) {
        unsafe {
            let h = self.window.0;
            SetWindowTextW(h, wide(tr("Capture mode")).as_ptr());
            let dpi = GetDpiForWindow(h).max(96) as i32;
            let px = |n| n * dpi / 96;
            let dc = GetDC(h);
            let old = SelectObject(dc, self.font.0 as _);
            let mut widths = [0; 5];
            for (i, label) in LABELS.iter().enumerate() {
                let label = wide(tr(label));
                let sz = crate::typography::measure(
                    h,
                    dc,
                    &label[..label.len() - 1],
                    1_000_000,
                    DT_SINGLELINE,
                );
                widths[i] = sz.cx + px(44);
                SetWindowTextW(GetDlgItem(h, (i + 1) as _), label.as_ptr());
            }
            SelectObject(dc, old);
            ReleaseDC(h, dc);
            let width = (widths.iter().sum::<i32>() + px(12)).min(self.bounds.width() as i32);
            SetWindowPos(
                h,
                null_mut(),
                self.bounds.x + (self.bounds.width() as i32 - width) / 2,
                self.bounds.y + px(16),
                width,
                px(42),
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let available = width - px(12);
            let total = widths.iter().sum::<i32>();
            let mut x = px(4);
            for (i, w) in widths.into_iter().enumerate() {
                let w = w * available / total;
                SetWindowPos(
                    GetDlgItem(h, (i + 1) as _),
                    null_mut(),
                    x,
                    px(4),
                    w,
                    px(34),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                x += w + px(1);
            }
        }
    }
    pub fn refresh(&mut self, palette: Palette, mode: usize) -> Result<()> {
        if self.smoothing != palette.text_smoothing {
            let dpi = unsafe { GetDpiForWindow(self.window.0).max(96) } as i32;
            let font = Font::new(
                "Segoe UI Variable Text",
                14 * dpi / 96,
                palette.text_smoothing,
            )?;
            let glyphs = Font::new("Segoe Fluent Icons", 17 * dpi / 96, palette.text_smoothing)?;
            for i in 1..=5 {
                unsafe {
                    SendMessageW(GetDlgItem(self.window.0, i), WM_SETFONT, font.0 as _, 0);
                }
            }
            self.font = font;
            self.glyphs = glyphs;
            self.smoothing = palette.text_smoothing;
        }
        self.set_style(palette, mode);
        self.labels();
        self.repaint();
        Ok(())
    }
    fn set_style(&self, palette: Palette, mode: usize) {
        STYLE.set(Some(Style {
            palette,
            mode,
            glyphs: self.glyphs.0,
        }));
    }
    pub fn select(&self, palette: Palette, mode: usize) {
        let previous = STYLE.get().map(|s| s.mode);
        if previous != Some(mode) {
            self.set_style(palette, mode);
            for i in previous.into_iter().chain([mode]) {
                unsafe {
                    RedrawWindow(
                        GetDlgItem(self.window.0, i as i32 + 1),
                        null_mut(),
                        null_mut(),
                        RDW_INVALIDATE | RDW_UPDATENOW,
                    );
                }
            }
        }
    }
}
fn cloak(window: HWND, hidden: bool) -> Result<()> {
    let value = i32::from(hidden);
    let hr =
        unsafe { DwmSetWindowAttribute(window, DWMWA_CLOAK as _, (&raw const value).cast(), 4) };
    windows::core::HRESULT(hr).ok()?;
    Ok(())
}
impl Drop for Toolbar {
    fn drop(&mut self) {
        STYLE.set(None);
        crate::typography::release();
    }
}
pub fn erase(h: HWND, dc: HDC) -> bool {
    let Some(s) = STYLE.get() else { return false };
    unsafe {
        let mut r = RECT::default();
        GetClientRect(h, &mut r);
        SetDCBrushColor(dc, s.palette.background);
        FillRect(dc, &r, GetStockObject(DC_BRUSH) as _);
    }
    true
}
pub fn paint(item: &DRAWITEMSTRUCT) {
    let Some(s) = STYLE.get() else { return };
    let Some(i) = item
        .CtlID
        .checked_sub(1)
        .map(|v| v as usize)
        .filter(|i| *i < 5)
    else {
        return;
    };
    unsafe {
        let r = item.rcItem;
        let dc = item.hDC;
        let dpi = GetDpiForWindow(item.hwndItem).max(96) as i32;
        let px = |n| n * dpi / 96;
        let active = s.mode == i || item.itemState & ODS_SELECTED != 0;
        let bg = if active {
            s.palette.accent
        } else {
            s.palette.surface
        };
        let fg = if active && s.palette.contrast {
            GetSysColor(COLOR_HIGHLIGHTTEXT)
        } else if active {
            if (bg & 255) * 299 + ((bg >> 8) & 255) * 587 + ((bg >> 16) & 255) * 114 >= 140000 {
                0
            } else {
                0xffffff
            }
        } else if item.itemState & ODS_DISABLED != 0 {
            s.palette.muted
        } else {
            s.palette.text
        };
        SetDCBrushColor(dc, bg);
        FillRect(dc, &r, GetStockObject(DC_BRUSH) as _);
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, fg);
        let old = SelectObject(dc, s.glyphs as _);
        let mut location = RECT {
            left: r.left + px(4),
            right: r.left + px(31),
            ..r
        };
        DrawTextW(
            dc,
            &GLYPHS[i],
            1,
            &mut location,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        SelectObject(dc, SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as _);
        let label = wide(text(item.hwndItem));
        location = RECT {
            left: r.left + px(32),
            right: r.right - px(3),
            ..r
        };
        SetBkColor(dc, bg);
        crate::typography::draw(
            item.hwndItem,
            dc,
            &label[..label.len() - 1],
            location,
            DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            s.palette.text_smoothing,
        );
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            let mut focus = r;
            InflateRect(&mut focus, -px(2), -px(2));
            DrawFocusRect(dc, &focus);
        }
        SelectObject(dc, old);
    }
}
