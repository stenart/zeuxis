// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{child, instance, small_icon, text, wide};
use crate::{
    Settings, i18n,
    preferences::appearance_message,
    theme::{self, Palette},
};
use anyhow::{Result, ensure};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::SystemServices::{SS_NOPREFIX, SS_OWNERDRAW},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

// DWLP_USER follows the dialog manager's LRESULT and DLGPROC slots.
const DWLP_USER: i32 = (size_of::<LRESULT>() + size_of::<DLGPROC>()) as i32;
const HEADING: i32 = 3000;
const BODY: i32 = 3001;
const REFRESH: u32 = WM_APP + 83;
const STYLE: u32 = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME as u32 | DS_CENTER as u32;
#[repr(C, align(4))]
struct Template {
    dialog: DLGTEMPLATE,
    menu: u16,
    class: u16,
    title: u16,
}
struct Prompt<'a> {
    title: &'a str,
    body: &'a str,
    choices: &'a [(i32, &'a str)],
    palette: Cell<Palette>,
    font: Cell<HFONT>,
    heading: Cell<HFONT>,
}
impl Drop for Prompt<'_> {
    fn drop(&mut self) {
        for font in [self.font.get(), self.heading.get()] {
            unsafe {
                DeleteObject(font as _);
            }
        }
    }
}
fn font(dpi: u32, size: i32, weight: i32, quality: u32) -> HFONT {
    unsafe {
        CreateFontW(
            -(size * dpi as i32 / 96),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as _,
            0,
            0,
            quality,
            0,
            wide("Segoe UI Variable Text").as_ptr(),
        )
    }
}
fn place(h: HWND, x: i32, y: i32, w: i32, height: i32) {
    unsafe {
        SetWindowPos(
            h,
            null_mut(),
            x,
            y,
            w,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
fn fill(dc: HDC, r: &RECT, color: u32) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, r, GetStockObject(DC_BRUSH) as _);
    }
}
fn measure(h: HWND, dc: HDC, f: HFONT, label: &str, width: i32, flags: u32) -> RECT {
    let value: Vec<_> = label.encode_utf16().collect();
    unsafe {
        let old = SelectObject(dc, f as _);
        let size = crate::typography::measure(h, dc, &value, width, flags);
        SelectObject(dc, old);
        RECT {
            right: size.cx,
            bottom: size.cy,
            ..Default::default()
        }
    }
}
impl Prompt<'_> {
    fn palette(&self, h: HWND) {
        let settings = Settings::load().unwrap_or_default();
        let pal = theme::palette(&settings);
        self.palette.set(pal);
        i18n::set_language(settings.language);
        let dark = i32::from(pal.dark);
        unsafe {
            DwmSetWindowAttribute(
                h,
                DWMWA_USE_IMMERSIVE_DARK_MODE as _,
                (&raw const dark).cast(),
                4,
            );
            let t = wide(if pal.dark {
                "DarkMode_Explorer"
            } else {
                "Explorer"
            });
            SetWindowTheme(
                GetDlgItem(h, BODY),
                if pal.contrast { null() } else { t.as_ptr() },
                null(),
            );
        }
    }
    fn create(&self, h: HWND) -> Result<()> {
        unsafe {
            SetWindowTextW(h, wide("Zeuxis").as_ptr());
            SendMessageW(h, WM_SETICON, ICON_SMALL as _, small_icon() as _);
        }
        child(
            h,
            "STATIC",
            "",
            SS_NOPREFIX | SS_OWNERDRAW,
            HEADING as _,
            [0; 4],
        )?;
        let body = self.body.replace("\r\n", "\n").replace('\n', "\r\n");
        child(
            h,
            "EDIT",
            &body,
            WS_TABSTOP | WS_VSCROLL | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32,
            BODY as _,
            [0; 4],
        )?;
        for &(id, _) in self.choices {
            child(
                h,
                "BUTTON",
                "",
                WS_TABSTOP | BS_OWNERDRAW as u32,
                id as _,
                [0; 4],
            )?;
        }
        self.refresh(h, true);
        unsafe {
            SetFocus(GetDlgItem(h, self.choices[0].0));
        }
        Ok(())
    }
    fn refresh(&self, h: HWND, center: bool) {
        self.palette(h);
        let dpi = unsafe { GetDpiForWindow(h) }.max(96);
        let px = |n: i32| n * dpi as i32 / 96;
        unsafe {
            let quality = self.palette.get().text_smoothing.gdi_quality();
            let regular = font(dpi, 15, 400, quality);
            let heading = font(dpi, 21, 400, quality);
            let old = [self.font.replace(regular), self.heading.replace(heading)];
            let title = i18n::tr(self.title);
            let header = GetDlgItem(h, HEADING);
            let edit = GetDlgItem(h, BODY);
            SetWindowTextW(header, wide(&title).as_ptr());
            SendMessageW(header, WM_SETFONT, heading as _, 0);
            SendMessageW(edit, WM_SETFONT, regular as _, 0);
            let dc = GetDC(h);
            let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as _,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &mut info);
            let area = info.rcWork;
            let width = px(560).min((area.right - area.left - px(32)).max(px(230)));
            let margin = px(20);
            let inner = width - 2 * margin;
            let header_height = if title.is_empty() {
                0
            } else {
                measure(h, dc, heading, &title, inner, DT_WORDBREAK).bottom
            };
            let mut y = margin;
            place(header, margin, y, inner, header_height);
            y += header_height + if header_height > 0 { px(12) } else { 0 };
            // EDIT computes its line count with the active font and wraps even
            // single long paths that have no natural word break.
            ShowScrollBar(edit, SB_VERT, 0);
            place(edit, margin, y, inner, px(40));
            let lines = SendMessageW(edit, EM_GETLINECOUNT, 0, 0).clamp(1, 10000) as i32;
            let line = measure(h, dc, regular, "Ag", inner, DT_SINGLELINE)
                .bottom
                .max(px(16));
            let mut widths = Vec::with_capacity(self.choices.len());
            let mut heights = Vec::with_capacity(self.choices.len());
            for &(id, label) in self.choices {
                let name = i18n::tr(label);
                let button = GetDlgItem(h, id);
                SetWindowTextW(button, wide(&name).as_ptr());
                SendMessageW(button, WM_SETFONT, regular as _, 0);
                widths.push(
                    (measure(h, dc, regular, &name, inner, DT_SINGLELINE).right + px(26))
                        .clamp(px(76), inner),
                );
                heights.push(
                    (measure(h, dc, regular, &name, inner - px(20), DT_WORDBREAK).bottom + px(14))
                        .max(px(33)),
                );
            }
            let gap = px(8);
            let gaps = gap * (self.choices.len() as i32 - 1);
            let total = widths.iter().sum::<i32>() + gaps;
            let stacked = total > inner;
            let button_height = if stacked {
                heights.iter().sum::<i32>() + gaps
            } else {
                *heights.iter().max().unwrap_or(&px(33))
            };
            let max_body = (area.bottom - area.top - px(100) - y - button_height - margin - px(20))
                .max(px(45));
            let natural_height = if self.body.is_empty() {
                0
            } else {
                lines * line + px(6)
            };
            let body_height = natural_height.min(max_body);
            place(edit, margin, y, inner, body_height);
            ShowScrollBar(edit, SB_VERT, i32::from(natural_height > max_body));
            y += body_height + px(18);
            let mut x = if stacked {
                margin
            } else {
                width - margin - total
            };
            for (i, &(id, _)) in self.choices.iter().enumerate() {
                place(
                    GetDlgItem(h, id),
                    x,
                    y,
                    if stacked { inner } else { widths[i] },
                    heights[i],
                );
                if stacked {
                    y += heights[i] + gap
                } else {
                    x += widths[i] + gap
                }
            }
            let client_bottom = if stacked {
                y - gap + margin
            } else {
                y + button_height + margin
            };
            let mut outer = RECT {
                right: width,
                bottom: client_bottom,
                ..Default::default()
            };
            AdjustWindowRectExForDpi(&mut outer, STYLE, 0, WS_EX_DLGMODALFRAME, dpi);
            let w = outer.right - outer.left;
            let height = outer.bottom - outer.top;
            let mut anchor = area;
            let owner = GetWindow(h, GW_OWNER);
            if !owner.is_null() {
                GetWindowRect(owner, &mut anchor);
            }
            let mut previous = RECT::default();
            GetWindowRect(h, &mut previous);
            let x = if center {
                (anchor.left + anchor.right - w) / 2
            } else {
                previous.left
            };
            let y = if center {
                (anchor.top + anchor.bottom - height) / 2
            } else {
                previous.top
            };
            place(
                h,
                x.clamp(area.left, (area.right - w).max(area.left)),
                y.clamp(area.top, (area.bottom - height).max(area.top)),
                w,
                height,
            );
            ReleaseDC(h, dc);
            RedrawWindow(
                h,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
            for f in old {
                DeleteObject(f as _);
            }
        }
    }
    fn button(&self, item: &DRAWITEMSTRUCT) {
        let pal = self.palette.get();
        let primary = item.CtlID == self.choices[0].0 as u32;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let dc = item.hDC;
        unsafe {
            let bg = if pressed { pal.accent } else { pal.surface };
            fill(dc, &item.rcItem, bg);
            if primary {
                fill(
                    dc,
                    &RECT {
                        top: item.rcItem.bottom - 2,
                        ..item.rcItem
                    },
                    pal.accent,
                );
            }
            let fg = if !pressed {
                pal.text
            } else if pal.contrast {
                GetSysColor(COLOR_HIGHLIGHTTEXT)
            } else if (bg & 255) * 299 + ((bg >> 8) & 255) * 587 + ((bg >> 16) & 255) * 114 > 128000
            {
                0
            } else {
                0xffffff
            };
            SetTextColor(dc, fg);
            SetBkMode(dc, TRANSPARENT as _);
            let label = text(item.hwndItem);
            let mut r = item.rcItem;
            InflateRect(&mut r, -6, -2);
            let old = SelectObject(dc, self.font.get() as _);
            SetBkColor(dc, bg);
            crate::typography::draw(
                item.hwndItem,
                dc,
                &label.encode_utf16().collect::<Vec<_>>(),
                r,
                DT_CENTER | DT_WORDBREAK | DT_VCENTER,
                pal.text_smoothing,
            );
            SelectObject(dc, old);
            if item.itemState & ODS_FOCUS != 0 {
                let mut r = item.rcItem;
                InflateRect(&mut r, -3, -3);
                DrawFocusRect(dc, &r);
            }
        }
    }
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe {
        if m == WM_INITDIALOG {
            SetWindowLongPtrW(h, DWLP_USER, l);
            let state = &*(l as *const Prompt);
            if state.create(h).is_err() {
                EndDialog(h, -1);
            }
            return 0;
        }
        let ptr = GetWindowLongPtrW(h, DWLP_USER) as *const Prompt;
        if ptr.is_null() {
            return 0;
        }
        let state = &*ptr;
        match m {
            WM_CLOSE => {
                EndDialog(h, IDCANCEL as _);
                1
            }
            WM_COMMAND => {
                let mut id = (w & 65535) as i32;
                if id == IDOK {
                    let focused = GetDlgCtrlID(GetFocus());
                    id = if state.choices.iter().any(|v| v.0 == focused) {
                        focused
                    } else {
                        state.choices[0].0
                    };
                }
                if id == IDCANCEL || state.choices.iter().any(|v| v.0 == id) {
                    EndDialog(h, id as _);
                    1
                } else {
                    0
                }
            }
            m if m == TDM_CLICK_BUTTON as u32 => {
                if state.choices.iter().any(|v| v.0 == w as i32) {
                    EndDialog(h, w as _);
                }
                1
            }
            WM_DRAWITEM if l != 0 => {
                let item = &*(l as *const DRAWITEMSTRUCT);
                if item.CtlType == ODT_STATIC {
                    let pal = state.palette.get();
                    let dc = item.hDC;
                    fill(dc, &item.rcItem, pal.background);
                    SetBkColor(dc, pal.background);
                    SetTextColor(dc, pal.text);
                    let old = SelectObject(dc, state.heading.get());
                    crate::typography::draw(
                        item.hwndItem,
                        dc,
                        &text(item.hwndItem).encode_utf16().collect::<Vec<_>>(),
                        item.rcItem,
                        DT_WORDBREAK,
                        pal.text_smoothing,
                    );
                    SelectObject(dc, old);
                } else {
                    state.button(item);
                }
                1
            }
            WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
                let pal = state.palette.get();
                let dc = w as HDC;
                SetTextColor(dc, pal.text);
                SetBkColor(dc, pal.background);
                SetDCBrushColor(dc, pal.background);
                GetStockObject(DC_BRUSH) as isize
            }
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                fill(w as HDC, &r, state.palette.get().background);
                1
            }
            WM_DPICHANGED => {
                let r = &*(l as *const RECT);
                place(h, r.left, r.top, r.right - r.left, r.bottom - r.top);
                PostMessageW(h, REFRESH, 0, 0);
                1
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
                PostMessageW(h, REFRESH, 0, 0);
                0
            }
            m if m == appearance_message() => {
                PostMessageW(h, REFRESH, 0, 0);
                1
            }
            REFRESH => {
                state.refresh(h, false);
                1
            }
            WM_NCDESTROY => {
                crate::typography::release();
                SetWindowLongPtrW(h, DWLP_USER, 0);
                0
            }
            _ => 0,
        }
    }
}
pub(super) fn show(parent: HWND, title: &str, body: &str, choices: &[(i32, &str)]) -> Result<i32> {
    ensure!(!choices.is_empty(), "A prompt needs a button");
    let template = Template {
        dialog: DLGTEMPLATE {
            style: STYLE,
            dwExtendedStyle: WS_EX_DLGMODALFRAME,
            cdit: 0,
            x: 0,
            y: 0,
            cx: 210,
            cy: 90,
        },
        menu: 0,
        class: 0,
        title: 0,
    };
    let state = Prompt {
        title,
        body,
        choices,
        palette: Cell::new(Palette::LIGHT),
        font: Cell::new(null_mut()),
        heading: Cell::new(null_mut()),
    };
    let selected = unsafe {
        DialogBoxIndirectParamW(
            instance(),
            &raw const template.dialog,
            parent,
            Some(proc),
            (&raw const state) as isize,
        )
    };
    ensure!(selected != -1, "{}", std::io::Error::last_os_error());
    Ok(selected as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::TextSmoothing;

    #[test]
    fn grayscale_glyph_edges_have_equal_rgb_coverage() {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 64,
                    biHeight: -48,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bitmap.is_null());
            let previous_bitmap = SelectObject(dc, bitmap);
            let ui_font = font(96, 15, 400, TextSmoothing::Grayscale.gdi_quality());
            assert!(!ui_font.is_null());
            let previous_font = SelectObject(dc, ui_font);
            PatBlt(dc, 0, 0, 64, 48, BLACKNESS);
            SetTextColor(dc, 0xffffff);
            SetBkMode(dc, TRANSPARENT as _);
            assert_ne!(TextOutW(dc, 2, 0, wide("Ag").as_ptr(), 2), 0);
            GdiFlush();
            let samples = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), 64 * 48);
            let neutral = samples.iter().all(|&[b, g, r, _]| r == g && g == b);
            let smoothed = samples.iter().any(|p| (1..255).contains(&p[0]));
            SelectObject(dc, previous_font);
            SelectObject(dc, previous_bitmap);
            DeleteObject(ui_font);
            DeleteObject(bitmap);
            DeleteDC(dc);
            assert!(
                neutral && smoothed,
                "expected antialiased, achromatic edges"
            );
        }
    }
}
