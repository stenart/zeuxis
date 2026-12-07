// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{QUIT, SETTINGS, UPDATE};
use crate::{
    Action, Settings,
    frame::Multi,
    i18n::tr,
    settings::{display_chord, wide},
    theme::{self, Palette},
};
use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Accessibility::*, Controls::*, HiDpi::*, Shell::*, WindowsAndMessaging::*},
};

struct Item {
    id: u32,
    disabled: bool,
    label: Vec<u16>,
    shortcut: Vec<u16>,
    caption: Vec<u16>,
    accessible: MSAAMENUINFO,
}
impl Item {
    fn new(id: usize, label: String, shortcut: String, disabled: bool) -> Self {
        let mut caption = if shortcut.is_empty() {
            wide(&label)
        } else {
            wide(format!("{label}\t{shortcut}"))
        };
        Self {
            id: id as _,
            disabled,
            label: label.encode_utf16().collect(),
            shortcut: shortcut.encode_utf16().collect(),
            accessible: MSAAMENUINFO {
                dwMSAASignature: MSAA_MENU_SIG as _,
                cchWText: (caption.len() - 1) as _,
                pszWText: caption.as_mut_ptr(),
            },
            caption,
        }
    }
}

struct Menu {
    owner: HWND,
    handle: HMENU,
    background: HBRUSH,
    font: HFONT,
    items: Vec<Item>,
    pal: Palette,
    dpi: i32,
    width: i32,
    row_height: i32,
    shortcut_width: i32,
}
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.handle);
            DeleteObject(self.background);
            DeleteObject(self.font);
        }
        if !self.pal.contrast {
            crate::typography::release();
        }
    }
}
impl Menu {
    fn px(&self, n: i32) -> i32 {
        (n * self.dpi + 48) / 96
    }
    fn new(
        owner: HWND,
        s: &Settings,
        update: Option<&crate::updates::Offer>,
        at: POINT,
    ) -> Result<Self> {
        let mut items: Vec<_> = Action::LABELS
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let label = format!("{}  ·  {}", tr(name), s.bindings[i]);
                Item::new(
                    i + 1,
                    label,
                    display_chord(&s.keys[i]),
                    i == 2 && s.multi == Multi::Disabled,
                )
            })
            .collect();
        items.push(Item::new(0, String::new(), String::new(), false));
        if let Some(offer) = update {
            items.push(Item::new(UPDATE, offer.label(), String::new(), false));
        }
        for (id, name) in [(SETTINGS, "Settings…"), (QUIT, "Exit")] {
            items.push(Item::new(id, tr(name), String::new(), false));
        }
        unsafe {
            let pal = theme::palette(s);
            let handle = CreatePopupMenu();
            ensure!(!handle.is_null(), "Cannot create tray menu");
            let mut menu = Self {
                owner,
                handle,
                pal,
                items,
                background: null_mut(),
                font: null_mut(),
                dpi: 96,
                width: 0,
                row_height: 0,
                shortcut_width: 0,
            };
            if !pal.contrast {
                menu.style(at)?;
            }
            for (index, row) in menu.items.iter().enumerate() {
                let mut info = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as _,
                    fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_STRING,
                    fType: if row.id == 0 {
                        MFT_SEPARATOR
                    } else {
                        MFT_STRING
                    },
                    fState: if row.disabled {
                        MFS_DISABLED
                    } else {
                        MFS_ENABLED
                    },
                    wID: row.id,
                    dwTypeData: row.caption.as_ptr().cast_mut(),
                    ..Default::default()
                };
                if !pal.contrast {
                    info.fType |= MFT_OWNERDRAW;
                    info.fMask |= MIIM_DATA;
                    info.dwItemData = &raw const row.accessible as usize;
                }
                ensure!(
                    InsertMenuItemW(handle, index as _, 1, &info) != 0,
                    "Cannot create tray menu"
                );
            }
            Ok(menu)
        }
    }
    fn style(&mut self, at: POINT) -> Result<()> {
        unsafe {
            let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
            // The resident owner is a hidden, zero-size tool window. Give the
            // menu loop, native font metrics and text renderer the anchor DPI.
            SetWindowPos(
                self.owner,
                null_mut(),
                at.x,
                at.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let dpi = GetDpiForWindow(self.owner).max(96);
            self.dpi = dpi as _;
            self.background = CreateSolidBrush(self.pal.background);
            let info = MENUINFO {
                cbSize: size_of::<MENUINFO>() as _,
                fMask: MIM_BACKGROUND | MIM_STYLE,
                hbrBack: self.background,
                dwStyle: MNS_NOCHECK,
                ..Default::default()
            };
            ensure!(
                !self.background.is_null() && SetMenuInfo(self.handle, &info) != 0,
                "Cannot create tray menu"
            );
            let mut metrics = NONCLIENTMETRICSW {
                cbSize: size_of::<NONCLIENTMETRICSW>() as _,
                ..Default::default()
            };
            ensure!(
                SystemParametersInfoForDpi(
                    SPI_GETNONCLIENTMETRICS,
                    metrics.cbSize,
                    (&raw mut metrics).cast(),
                    0,
                    dpi
                ) != 0,
                "Cannot create tray menu"
            );
            metrics.lfMenuFont.lfQuality = self.pal.text_smoothing.gdi_quality() as _;
            self.font = CreateFontIndirectW(&metrics.lfMenuFont);
            ensure!(!self.font.is_null(), "Cannot create tray menu");
            let dc = GetDC(null_mut());
            ensure!(!dc.is_null(), "Cannot create tray menu");
            let old = SelectObject(dc, self.font);
            let extent =
                |s: &[u16]| crate::typography::measure(self.owner, dc, s, 100_000, DT_SINGLELINE);
            let mut widest = 0;
            for row in &self.items {
                let label = extent(&row.label);
                widest = widest.max(label.cx);
                self.row_height = self.row_height.max(label.cy + self.px(10));
                self.shortcut_width = self.shortcut_width.max(extent(&row.shortcut).cx);
            }
            SelectObject(dc, old);
            ReleaseDC(null_mut(), dc);
            self.width = widest + self.px(32) + self.shortcut_width;
            if self.shortcut_width > 0 {
                self.width += self.px(20);
            }
            let mut display = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as _,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut display) != 0 {
                self.width = self
                    .width
                    .min((display.rcWork.right - display.rcWork.left - self.px(16)).max(1));
            }
        }
        Ok(())
    }
    fn draw(&self, draw: &DRAWITEMSTRUCT, row: &Item) {
        let dc = draw.hDC;
        let mut rect = draw.rcItem;
        let pal = self.pal;
        let selected = draw.itemState & ODS_SELECTED != 0;
        unsafe {
            let saved = SaveDC(dc);
            let fill = |rect: &RECT, color| {
                SetDCBrushColor(dc, color);
                FillRect(dc, rect, GetStockObject(DC_BRUSH) as _);
            };
            let background = if selected {
                pal.surface
            } else {
                pal.background
            };
            fill(&rect, background);
            if row.id == 0 {
                rect.left += self.px(8);
                rect.right -= self.px(8);
                rect.top = (rect.top + rect.bottom) / 2;
                rect.bottom = rect.top + self.px(1);
                fill(&rect, pal.surface);
            } else {
                if selected && !row.disabled {
                    fill(
                        &RECT {
                            left: rect.left + self.px(3),
                            right: rect.left + self.px(6),
                            top: rect.top + self.px(6),
                            bottom: rect.bottom - self.px(6),
                        },
                        pal.accent,
                    );
                }
                SelectObject(dc, self.font);
                SetBkColor(dc, background);
                SetBkMode(dc, OPAQUE as _);
                rect.left += self.px(14);
                rect.right -= self.px(14);
                let flags = DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
                if !row.shortcut.is_empty() {
                    SetTextColor(dc, pal.muted);
                    let shortcut = RECT {
                        left: rect.right - self.shortcut_width,
                        ..rect
                    };
                    crate::typography::draw(
                        self.owner,
                        dc,
                        &row.shortcut,
                        shortcut,
                        flags | DT_RIGHT,
                        pal.text_smoothing,
                    );
                    rect.right -= self.shortcut_width + self.px(14);
                }
                SetTextColor(dc, if row.disabled { pal.muted } else { pal.text });
                crate::typography::draw(
                    self.owner,
                    dc,
                    &row.label,
                    rect,
                    flags,
                    pal.text_smoothing,
                );
            }
            RestoreDC(dc, saved);
        }
    }
    fn menu_char(&self, key: u16) -> isize {
        let matches = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                !row.disabled
                    && row.label.first().is_some_and(|ch| unsafe {
                        windows_sys::Win32::Globalization::CompareStringOrdinal(ch, 1, &key, 1, 1)
                            == windows_sys::Win32::Globalization::CSTR_EQUAL
                    })
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [] => 0,
            [only] => ((MNC_EXECUTE << 16) as usize | only) as _,
            _ => {
                let next = matches
                    .iter()
                    .position(|i| unsafe {
                        GetMenuState(self.handle, *i as _, MF_BYPOSITION) & MF_HILITE != 0
                    })
                    .map_or(0, |pos| (pos + 1) % matches.len());
                ((MNC_SELECT << 16) as usize | matches[next]) as _
            }
        }
    }
}

// The subclass is installed only for TrackPopupMenu's synchronous menu loop.
unsafe extern "system" fn subclass(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    _: usize,
    data: usize,
) -> isize {
    unsafe {
        let menu = &*(data as *const Menu);
        match msg {
            WM_MEASUREITEM if w == 0 && l != 0 => {
                let measure = &mut *(l as *mut MEASUREITEMSTRUCT);
                if measure.CtlType == ODT_MENU {
                    measure.itemWidth = menu.width as _;
                    measure.itemHeight = if measure.itemID == 0 {
                        menu.px(9)
                    } else {
                        menu.row_height
                    } as _;
                    return 1;
                }
            }
            WM_DRAWITEM if w == 0 && l != 0 => {
                let draw = &*(l as *const DRAWITEMSTRUCT);
                if draw.CtlType == ODT_MENU
                    && draw.hwndItem == menu.handle
                    && let Some(row) = menu.items.iter().find(|r| r.id == draw.itemID)
                {
                    menu.draw(draw, row);
                    return 1;
                }
            }
            WM_MENUCHAR if l == menu.handle as isize => return menu.menu_char(w as u16),
            _ => (),
        }
        DefSubclassProc(h, msg, w, l)
    }
}

pub(super) fn popup(
    h: HWND,
    settings: &Settings,
    update: Option<&crate::updates::Offer>,
) -> Result<usize> {
    let mut at = crate::capture::pointer()?;
    unsafe {
        // Keyboard invocation can leave the mouse on a different monitor.
        let icon = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
            hWnd: h,
            uID: 1,
            ..Default::default()
        };
        let mut rect = RECT::default();
        if Shell_NotifyIconGetRect(&icon, &mut rect) >= 0 && PtInRect(&rect, at) == 0 {
            at = POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            };
        }
        let menu = Menu::new(h, settings, update, at)?;
        let owner_draw = !menu.pal.contrast;
        if owner_draw {
            ensure!(
                SetWindowSubclass(h, Some(subclass), 1, &raw const menu as usize) != 0,
                "Cannot create tray menu"
            );
        }
        SetForegroundWindow(h);
        let selected = TrackPopupMenu(
            menu.handle,
            TPM_RIGHTBUTTON | TPM_RETURNCMD,
            at.x,
            at.y,
            0,
            h,
            null(),
        );
        if owner_draw {
            RemoveWindowSubclass(h, Some(subclass), 1);
        }
        PostMessageW(h, WM_NULL, 0, 0);
        Ok(selected as _)
    }
}
