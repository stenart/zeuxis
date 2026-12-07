// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};

fn option_text(h: HWND, index: usize) -> Vec<u16> {
    unsafe {
        let count = SendMessageW(h, CB_GETLBTEXTLEN, index, 0);
        if count < 0 {
            return Vec::new();
        }
        let mut label = vec![0; count as usize + 1];
        let length = SendMessageW(h, CB_GETLBTEXT, index, label.as_mut_ptr() as _);
        label.truncate(length.max(0) as usize);
        label
    }
}

fn foreground_on(color: u32) -> u32 {
    if (color & 255) * 299 + ((color >> 8) & 255) * 587 + ((color >> 16) & 255) * 114 > 128000 {
        0
    } else {
        0xffffff
    }
}

pub(super) fn draw_item(item: &DRAWITEMSTRUCT) {
    // USER32 can request multiple rows while its popup is opening. Publish the
    // background, DirectWrite label and focus indicator together for each row.
    unsafe {
        let mut dc = null_mut();
        let buffer = BeginBufferedPaint(item.hDC, &item.rcItem, BPBF_TOPDOWNDIB, null(), &mut dc);
        if buffer == 0 {
            paint_item(item, item.hDC);
        } else {
            paint_item(item, dc);
            EndBufferedPaint(buffer, 1);
        }
    }
}

fn paint_item(item: &DRAWITEMSTRUCT, dc: HDC) {
    let pal = COLORS_USED.get();
    let selected = item.itemState & ODS_SELECTED != 0;
    let bg = if selected { pal.accent } else { pal.surface };
    unsafe {
        let fg = if selected && pal.contrast {
            GetSysColor(COLOR_HIGHLIGHTTEXT)
        } else if selected {
            foreground_on(bg)
        } else {
            pal.text
        };
        paint_rect(dc, &item.rcItem, bg);
        SetTextColor(dc, fg);
        SetBkColor(dc, bg);
        SetBkMode(dc, TRANSPARENT as _);
        let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
        let old = SelectObject(dc, font as _);
        let mut r = item.rcItem;
        r.left += scaled(item.hwndItem, 8);
        // With no selection Windows asks us to paint an empty focus rectangle.
        if item.itemID != u32::MAX {
            typography::draw(
                item.hwndItem,
                dc,
                &option_text(item.hwndItem, item.itemID as usize),
                r,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                pal.text_smoothing,
            );
        }
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            DrawFocusRect(dc, &item.rcItem);
        }
        SelectObject(dc, old);
    }
}

// The native combo continues to own its popup, keyboard navigation,
// selection, and accessibility. Only its collapsed face is painted here.
fn face(h: HWND, dc: HDC) {
    unsafe {
        let pal = COLORS_USED.get();
        let mut rect = RECT::default();
        GetClientRect(h, &mut rect);
        let focus = GetFocus() == h;
        let edge = if focus {
            pal.accent
        } else if pal.contrast {
            pal.text
        } else if pal.dark {
            theme::rgb(91, 94, 99)
        } else {
            theme::rgb(179, 183, 188)
        };
        paint_rect(dc, &rect, edge);
        let mut interior = rect;
        InflateRect(&mut interior, -scaled(h, 1), -scaled(h, 1));
        paint_rect(dc, &interior, pal.surface);
        if focus {
            paint_rect(
                dc,
                &RECT {
                    top: rect.bottom - scaled(h, 2),
                    ..rect
                },
                pal.accent,
            );
        }
        let fg = if IsWindowEnabled(h) != 0 {
            pal.text
        } else {
            pal.muted
        };
        let font = SendMessageW(h, WM_GETFONT, 0, 0);
        let old_font = SelectObject(dc, font as _);
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, fg);
        SetBkColor(dc, pal.surface);
        let idx = SendMessageW(h, CB_GETCURSEL, 0, 0);
        let label = RECT {
            left: scaled(h, 9),
            right: rect.right - scaled(h, 26),
            top: interior.top + scaled(h, 1),
            bottom: interior.bottom - scaled(h, 1),
        };
        if idx >= 0 {
            typography::draw(
                h,
                dc,
                &option_text(h, idx as usize),
                label,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                pal.text_smoothing,
            );
        }
        SelectObject(dc, old_font);
        let old_pen = SelectObject(dc, GetStockObject(DC_PEN));
        SetDCPenColor(dc, fg);
        let x = rect.right - scaled(h, 14);
        let y = rect.bottom / 2;
        MoveToEx(dc, x - scaled(h, 4), y - scaled(h, 2), null_mut());
        LineTo(dc, x, y + scaled(h, 2));
        LineTo(dc, x + scaled(h, 4), y - scaled(h, 2));
        SelectObject(dc, old_pen);
        if focus && pal.contrast {
            DrawFocusRect(dc, &interior);
        }
    }
}
unsafe extern "system" fn subclass(
    h: HWND,
    m: u32,
    w: usize,
    l: isize,
    id: usize,
    _data: usize,
) -> isize {
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                if !dc.is_null() {
                    face(h, dc);
                }
                EndPaint(h, &ps);
                0
            }
            WM_PRINTCLIENT | WM_PRINT => {
                face(h, w as HDC);
                0
            }
            WM_ERASEBKGND => 1,
            WM_NCDESTROY => {
                RemoveWindowSubclass(h, Some(subclass), id);
                DefSubclassProc(h, m, w, l)
            }
            WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE | CB_SETCURSEL | WM_SETFONT
            | WM_THEMECHANGED => {
                let result = DefSubclassProc(h, m, w, l);
                InvalidateRect(h, null(), 0);
                result
            }
            _ => DefSubclassProc(h, m, w, l),
        }
    }
}
pub(super) fn style(h: HWND) -> Result<()> {
    ensure!(
        unsafe { SetWindowSubclass(h, Some(subclass), 1, 0) } != 0,
        "Could not style the selection control"
    );
    Ok(())
}

// A dropdown's window height sets its list height. Its closed face has
// separate metrics and a theme/DPI-dependent frame around the selection.
pub(super) fn size_face(h: HWND, height: i32) {
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(h, &mut rect);
        let delta = height - (rect.bottom - rect.top);
        if delta != 0 {
            let item = SendMessageW(h, CB_GETITEMHEIGHT, usize::MAX, 0);
            if item >= 0 {
                SendMessageW(
                    h,
                    CB_SETITEMHEIGHT,
                    usize::MAX,
                    (item + delta as isize).max(1),
                );
            }
        }
    }
}
