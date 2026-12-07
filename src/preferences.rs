// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod combo;
mod layout;
#[cfg(test)]
mod tests;
use crate::{
    Action,
    i18n::tr,
    settings::*,
    theme::{self, Palette},
    typography,
    winui::*,
};
use anyhow::{Result, ensure};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    System::SystemServices::{SS_CENTERIMAGE, SS_NOPREFIX, SS_OWNERDRAW},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const FORM: &str = "Zeuxis.Preferences";
pub const APPLY: usize = 40;
pub const CANCEL: usize = 41;
pub const OK: usize = 43;
pub const EVENT: u32 = WM_APP + 30;
pub const REFLOW: u32 = WM_APP + 31;
pub const COLORS: u32 = WM_APP + 32;
const SCROLL: u32 = WM_APP + 33;
const CONTENT: &str = "Zeuxis.Preferences.Page";
const NAV: usize = 100;
const GENERAL: usize = 0;
const CAPTURE: usize = 1;
const SHORTCUTS: usize = 2;
const FORMATS: usize = 3;
const CLIPBOARD: usize = 4;
const NAMING: usize = 5;
const WORKFLOWS: usize = 6;
const DESTINATIONS: usize = 7;
const MUTED_LABEL: isize = 1;
const ABOUT: usize = 8;
const CHANGELOG: usize = 9;
const PAGES: [&str; 10] = [
    "General",
    "Capture & overlay",
    "Shortcuts",
    "Formats",
    "Clipboard",
    "File naming",
    "Workflows",
    "Destinations",
    "About & licenses",
    "Changelog",
];
const GLYPHS: [u16; 10] = [
    0xe713, 0xe722, 0xe765, 0xe91b, 0xe77f, 0xe8a5, 0xe8b1, 0xe838, 0xe946, 0xe81c,
];
pub fn appearance_message() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe {
        RegisterWindowMessageW(wide("Zeuxis.AppearanceChanged").as_ptr())
    })
}
thread_local! {
    static COLORS_USED: Cell<Palette> = const { Cell::new(Palette::LIGHT) };
    static ACTIVE_PAGE: Cell<usize> = const { Cell::new(0) };
    static GLYPH_FONT: Cell<HFONT> = const { Cell::new(null_mut()) };
}
fn paint_rect(dc: HDC, rect: &RECT, color: u32) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, rect, GetStockObject(DC_BRUSH) as _);
    }
}
fn glyph_text(dc: HDC, text: &[u16], mut r: RECT, flags: u32) {
    // DrawTextW can dereference its string even with an explicit zero count.
    if text.is_empty() {
        return;
    }
    unsafe {
        DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut r, flags);
    }
}
fn draw_button(item: &DRAWITEMSTRUCT) {
    let colors = COLORS_USED.get();
    let id = item.CtlID as usize;
    let nav = (NAV..NAV + PAGES.len()).contains(&id);
    let active = nav && ACTIVE_PAGE.get() + NAV == id;
    let p = |v: i32| unsafe { v * GetDpiForWindow(item.hwndItem).max(96) as i32 / 96 };
    let mut r = item.rcItem;
    let dc = item.hDC;
    unsafe {
        let normal = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
        let old = SelectObject(dc, normal as _);
        let pressed = item.itemState & ODS_SELECTED != 0;
        let color = if pressed {
            colors.accent
        } else if nav && !active {
            colors.background
        } else {
            colors.surface
        };
        paint_rect(dc, &r, color);
        if active || (id == OK && item.itemState & ODS_DISABLED == 0) {
            let strip = if nav {
                RECT {
                    right: r.left + p(3),
                    top: r.top + p(6),
                    bottom: r.bottom - p(6),
                    ..r
                }
            } else {
                RECT {
                    top: r.bottom - p(2),
                    ..r
                }
            };
            paint_rect(dc, &strip, colors.accent);
        }
        let fg = if pressed && colors.contrast {
            GetSysColor(COLOR_HIGHLIGHTTEXT)
        } else if pressed {
            if ((color & 255) * 299 + ((color >> 8) & 255) * 587 + ((color >> 16) & 255) * 114)
                > 128000
            {
                0
            } else {
                0xffffff
            }
        } else if item.itemState & ODS_DISABLED != 0 && colors.contrast {
            GetSysColor(COLOR_GRAYTEXT)
        } else if item.itemState & ODS_DISABLED != 0 {
            colors.muted
        } else {
            colors.text
        };
        SetTextColor(dc, fg);
        SetBkMode(dc, TRANSPARENT as _);
        if nav {
            let icon = GLYPH_FONT.get();
            if !icon.is_null() {
                SelectObject(dc, icon as _);
            }
            let gr = RECT {
                left: r.left + p(8),
                right: r.left + p(38),
                ..r
            };
            glyph_text(
                dc,
                &[GLYPHS[id - NAV]],
                gr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            SelectObject(dc, normal as _);
            r.left += p(42);
        }
        let label: Vec<_> = text(item.hwndItem).encode_utf16().collect();
        SetBkColor(dc, color);
        InflateRect(&mut r, -p(2), -p(2));
        let flags = if nav {
            DT_WORDBREAK | DT_LEFT
        } else {
            DT_SINGLELINE | DT_END_ELLIPSIS | DT_CENTER
        };
        typography::draw(
            item.hwndItem,
            dc,
            &label,
            r,
            flags | DT_VCENTER,
            colors.text_smoothing,
        );
        if item.itemState & ODS_FOCUS != 0 && item.itemState & ODS_NOFOCUSRECT == 0 {
            let mut focus = item.rcItem;
            InflateRect(&mut focus, -p(3), -p(3));
            DrawFocusRect(dc, &focus);
        }
        SelectObject(dc, old);
    }
}
// Keep the last composed frame visible while native controls are rebuilt.
struct PageUpdate(HWND);
impl PageUpdate {
    fn begin(h: HWND) -> Self {
        unsafe {
            if IsWindowVisible(h) != 0 {
                SendMessageW(h, WM_SETREDRAW, 0, 0);
                Self(h)
            } else {
                Self(null_mut())
            }
        }
    }
}
impl Drop for PageUpdate {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                SendMessageW(self.0, WM_SETREDRAW, 1, 0);
                RedrawWindow(
                    self.0,
                    null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
    }
}
fn scaled(h: HWND, v: i32) -> i32 {
    unsafe { v * GetDpiForWindow(h).max(96) as i32 / 96 }
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe {
        let parent = GetParent(h);
        let form = if parent.is_null() { h } else { parent };
        match m {
            WM_CLOSE => {
                PostMessageW(form, EVENT, CANCEL, 0);
                0
            }
            WM_COMMAND => {
                PostMessageW(form, EVENT, w, l);
                0
            }
            WM_VSCROLL if !parent.is_null() => {
                PostMessageW(form, SCROLL, w, 0);
                0
            }
            WM_MOUSEWHEEL => {
                let delta = (w >> 16) as i16;
                PostMessageW(
                    form,
                    SCROLL,
                    if delta > 0 {
                        SB_LINEUP as usize
                    } else {
                        SB_LINEDOWN as usize
                    },
                    0,
                );
                0
            }
            WM_SIZE if parent.is_null() && w != SIZE_MINIMIZED as usize => {
                // USER32 runs its own message loop while dragging window edges.
                // Resize here so layout also runs inside that loop.
                layout::resize(h);
                0
            }
            WM_NCDESTROY if parent.is_null() => {
                layout::forget(h);
                typography::release();
                DefWindowProcW(h, m, w, l)
            }
            WM_GETMINMAXINFO if parent.is_null() => {
                let mm = &mut *(l as *mut MINMAXINFO);
                mm.ptMinTrackSize = POINT {
                    x: scaled(h, 660),
                    y: scaled(h, 440),
                };
                0
            }
            WM_DPICHANGED if parent.is_null() => {
                let r = &*(l as *const RECT);
                SetWindowPos(
                    h,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                PostMessageW(h, REFLOW, 1, 0);
                0
            }
            WM_SETTINGCHANGE
            | WM_SYSCOLORCHANGE
            | WM_THEMECHANGED
            | WM_DWMCOLORIZATIONCOLORCHANGED
                if parent.is_null() =>
            {
                PostMessageW(h, COLORS, 0, 0);
                DefWindowProcW(h, m, w, l)
            }
            WM_MEASUREITEM if l != 0 => {
                let item = &mut *(l as *mut MEASUREITEMSTRUCT);
                if item.CtlType == ODT_COMBOBOX {
                    item.itemHeight = scaled(h, 27) as u32;
                    1
                } else {
                    DefWindowProcW(h, m, w, l)
                }
            }
            WM_DRAWITEM if l != 0 => {
                let item = &*(l as *const DRAWITEMSTRUCT);
                if item.CtlType == ODT_COMBOBOX {
                    combo::draw_item(item);
                } else if item.CtlType == ODT_STATIC {
                    let pal = COLORS_USED.get();
                    let child = item.hwndItem;
                    let dc = item.hDC;
                    let muted = GetWindowLongPtrW(child, GWLP_USERDATA) == MUTED_LABEL;
                    SetTextColor(
                        dc,
                        if muted && pal.contrast {
                            GetSysColor(COLOR_GRAYTEXT)
                        } else if muted {
                            pal.muted
                        } else {
                            pal.text
                        },
                    );
                    SetBkColor(dc, pal.background);
                    paint_rect(dc, &item.rcItem, pal.background);
                    let old = SelectObject(dc, SendMessageW(child, WM_GETFONT, 0, 0) as _);
                    let flags = if GetWindowLongPtrW(child, GWL_STYLE) as u32 & SS_CENTERIMAGE != 0
                    {
                        DT_VCENTER | DT_WORDBREAK
                    } else {
                        DT_WORDBREAK
                    };
                    typography::draw(
                        child,
                        dc,
                        &text(child).encode_utf16().collect::<Vec<_>>(),
                        item.rcItem,
                        flags,
                        pal.text_smoothing,
                    );
                    SelectObject(dc, old);
                } else {
                    draw_button(item);
                }
                1
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let pal = COLORS_USED.get();
                let dc = w as HDC;
                let bg = if m == WM_CTLCOLOREDIT || m == WM_CTLCOLORLISTBOX {
                    pal.surface
                } else {
                    pal.background
                };
                SetTextColor(
                    dc,
                    if IsWindowEnabled(l as HWND) != 0
                        && !(m == WM_CTLCOLORSTATIC
                            && GetDlgCtrlID(l as HWND) == 0
                            && GetWindowLongPtrW(l as HWND, GWLP_USERDATA) == MUTED_LABEL)
                    {
                        pal.text
                    } else if pal.contrast {
                        GetSysColor(COLOR_GRAYTEXT)
                    } else {
                        pal.muted
                    },
                );
                SetBkColor(dc, bg);
                SetDCBrushColor(dc, bg);
                GetStockObject(DC_BRUSH) as isize
            }
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                GetClientRect(h, &mut r);
                paint_rect(w as HDC, &r, COLORS_USED.get().background);
                1
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}
pub fn register_classes() -> Result<()> {
    class(FORM, Some(proc), null_mut())?;
    class(CONTENT, Some(proc), null_mut())
}

struct Font(HFONT);
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0 as _);
        }
    }
}
impl Font {
    fn new(h: HWND, size: i32, glyphs: bool, smoothing: TextSmoothing) -> Result<Self> {
        let face = wide(if glyphs {
            "Segoe Fluent Icons"
        } else {
            "Segoe UI Variable Text"
        });
        let font = unsafe {
            CreateFontW(
                -scaled(h, size),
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
                face.as_ptr(),
            )
        };
        ensure!(!font.is_null(), "Could not create settings font");
        Ok(Self(font))
    }
}
// Each row starts at column zero. Its fields use a 1000-unit horizontal grid;
// the layout measures labels and assigns uniform heights and gaps in DIPs.
#[derive(Clone, Copy)]
struct Item {
    h: HWND,
    id: usize,
    x: i32,
    end: i32,
    label: bool,
    wrapped: bool,
    combo: bool,
}
pub struct Form {
    managed: bool,
    pub original: Settings,
    pub draft: Settings,
    pub window: Window,
    content: HWND,
    title: HWND,
    sidebar: Vec<HWND>,
    footer: Vec<HWND>,
    font: Font,
    font_dpi: u32,
    heading: Font,
    icons: Font,
    fields: Vec<Item>,
    page: usize,
    scroll: std::rc::Rc<Cell<i32>>,
    profile: usize,
    output: usize,
    codec: usize,
    task: usize,
    dest: usize,
    recording: Option<usize>,
}
fn position(h: HWND, x: i32, y: i32, w: i32, height: i32) {
    unsafe {
        SetWindowPos(
            h,
            null_mut(),
            x,
            y,
            w.max(1),
            height.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
impl Form {
    pub fn new(s: &Settings) -> Result<Self> {
        Self::with_installation(s, zeuxis_distribution::managed(), GENERAL)
    }
    pub fn changelog(s: &Settings) -> Result<Self> {
        Self::with_installation(s, true, CHANGELOG)
    }
    fn with_installation(s: &Settings, managed: bool, page: usize) -> Result<Self> {
        let dpi = unsafe { GetDpiForSystem().max(96) } as i32;
        let mut width = 880 * dpi / 96;
        let mut height = 710 * dpi / 96;
        let mut work = RECT::default();
        if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0) } != 0 {
            width = width.min(work.right - work.left);
            height = height.min(work.bottom - work.top);
        }
        let window = window(
            FORM,
            &tr("Zeuxis settings"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            WS_EX_CONTROLPARENT | WS_EX_COMPOSITED,
            [CW_USEDEFAULT, CW_USEDEFAULT, width, height],
            null_mut(),
        )?;
        let h = window.0;
        let font = Font::new(h, 15, false, s.text_smoothing)?;
        let heading = Font::new(h, 29, false, s.text_smoothing)?;
        let icons = Font::new(h, 18, true, s.text_smoothing)?;
        let mut sidebar = Vec::new();
        for (i, name) in PAGES.iter().enumerate() {
            sidebar.push(child(
                h,
                "BUTTON",
                &tr(name),
                WS_TABSTOP | BS_OWNERDRAW as u32,
                NAV + i,
                [0; 4],
            )?);
        }
        let mut footer = Vec::new();
        for (id, name) in [(OK, "OK"), (CANCEL, "Cancel"), (APPLY, "Apply")] {
            footer.push(child(
                h,
                "BUTTON",
                &tr(name),
                WS_TABSTOP | BS_OWNERDRAW as u32,
                id,
                [0; 4],
            )?);
        }
        let title = child(h, "STATIC", "", SS_NOPREFIX | SS_OWNERDRAW, 0, [0; 4])?;
        let content = child(h, CONTENT, "", WS_VSCROLL | WS_CLIPCHILDREN, 0, [0; 4])?;
        unsafe {
            SetWindowLongPtrW(content, GWL_EXSTYLE, WS_EX_CONTROLPARENT as _);
        }
        let mut f = Self {
            managed,
            original: s.clone(),
            draft: s.clone(),
            window,
            content,
            title,
            sidebar,
            footer,
            font,
            font_dpi: unsafe { GetDpiForWindow(h) },
            heading,
            icons,
            fields: vec![],
            page,
            scroll: Default::default(),
            profile: 0,
            output: 0,
            codec: 0,
            task: 0,
            dest: 0,
            recording: None,
        };
        f.appearance(s);
        f.retranslate();
        f.rebuild()?;
        unsafe {
            ShowWindow(h, SW_SHOW);
            SetForegroundWindow(h);
            SetFocus(f.sidebar[page]);
        }
        Ok(f)
    }
    pub fn appearance(&self, s: &Settings) {
        let pal = theme::palette(s);
        COLORS_USED.set(pal);
        GLYPH_FONT.set(self.icons.0);
        unsafe {
            let dark = i32::from(pal.dark);
            DwmSetWindowAttribute(
                self.window.0,
                DWMWA_USE_IMMERSIVE_DARK_MODE as _,
                (&raw const dark).cast(),
                4,
            );
            let style = if pal.dark {
                wide("DarkMode_Explorer")
            } else {
                wide("Explorer")
            };
            for h in self
                .sidebar
                .iter()
                .chain(&self.footer)
                .copied()
                .chain(self.fields.iter().map(|w| w.h))
            {
                SetWindowTheme(
                    h,
                    if pal.contrast { null() } else { style.as_ptr() },
                    null(),
                );
                SendMessageW(h, WM_SETFONT, self.font.0 as _, 1);
            }
            SendMessageW(self.title, WM_SETFONT, self.heading.0 as _, 1);
            RedrawWindow(
                self.window.0,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
    }
    pub fn dpi_changed(&mut self) -> Result<()> {
        let h = self.window.0;
        self.font_dpi = unsafe { GetDpiForWindow(h) };
        let smoothing = self.original.text_smoothing;
        self.font = Font::new(h, 15, false, smoothing)?;
        self.heading = Font::new(h, 29, false, smoothing)?;
        self.icons = Font::new(h, 18, true, smoothing)?;
        self.appearance(&self.original);
        Ok(())
    }
    fn retranslate(&self) {
        unsafe {
            SetWindowTextW(self.window.0, wide(tr("Zeuxis settings")).as_ptr());
            for (h, caption) in self.sidebar.iter().zip(PAGES) {
                SetWindowTextW(*h, wide(tr(caption)).as_ptr());
            }
            for (h, caption) in self.footer.iter().zip(["OK", "Cancel", "Apply"]) {
                SetWindowTextW(*h, wide(tr(caption)).as_ptr());
            }
        }
    }
    pub fn layout(&self) {
        layout::resize(self.window.0);
    }
    fn add(
        &mut self,
        kind: &str,
        text: &str,
        style: u32,
        id: usize,
        columns: [i32; 2],
    ) -> Result<HWND> {
        let [x, end] = columns;
        let h = child(
            self.content,
            kind,
            text,
            style
                | if kind == "STATIC" {
                    SS_NOPREFIX | SS_OWNERDRAW
                } else {
                    0
                },
            id,
            [0; 4],
        )?;
        unsafe {
            SendMessageW(h, WM_SETFONT, self.font.0 as _, 0);
        }
        self.fields.push(Item {
            h,
            id,
            x,
            end,
            label: kind == "STATIC",
            wrapped: kind == "STATIC" && style & SS_CENTERIMAGE == 0,
            combo: kind == "COMBOBOX",
        });
        Ok(h)
    }
    fn label(&mut self, s: &str, columns: [i32; 2]) -> Result<()> {
        self.add("STATIC", &tr(s), SS_CENTERIMAGE, 0, columns)?;
        Ok(())
    }
    fn note(&mut self, s: &str) -> Result<()> {
        self.add("STATIC", &tr(s), 0, 0, [0, 1000])?;
        Ok(())
    }
    fn row_label(&mut self, s: &str) -> Result<()> {
        self.label(s, [0, 410])
    }
    fn button(&mut self, id: usize, s: &str, columns: [i32; 2]) -> Result<()> {
        self.add(
            "BUTTON",
            &tr(s),
            WS_TABSTOP | BS_OWNERDRAW as u32,
            id,
            columns,
        )?;
        Ok(())
    }
    fn edit(&mut self, id: usize, value: &str, columns: [i32; 2]) -> Result<()> {
        let h = self.add(
            "EDIT",
            value,
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            id,
            columns,
        )?;
        layout::center_edit(h)
    }
    fn read_only(&mut self, id: usize, value: &str) -> Result<()> {
        let value = value.replace("\r\n", "\n").replace('\n', "\r\n");
        self.add(
            "EDIT",
            &value,
            WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
            id,
            [0, 1000],
        )?;
        Ok(())
    }
    fn options(
        &mut self,
        id: usize,
        items: &[String],
        idx: usize,
        columns: [i32; 2],
    ) -> Result<()> {
        let h = self.add(
            "COMBOBOX",
            "",
            WS_TABSTOP
                | WS_VSCROLL
                | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
            id,
            columns,
        )?;
        combo::style(h)?;
        unsafe {
            for s in items {
                SendMessageW(h, CB_ADDSTRING, 0, wide(s).as_ptr() as _);
            }
            SendMessageW(h, CB_SETCURSEL, idx, 0);
        }
        Ok(())
    }
    fn choices(&mut self, id: usize, title: &str, items: &[&str], idx: usize) -> Result<()> {
        self.row_label(title)?;
        self.options(
            id,
            &items.iter().map(|s| tr(s)).collect::<Vec<_>>(),
            idx,
            [410, 1000],
        )
    }
    fn toggle(&mut self, id: usize, title: &str, value: bool) -> Result<()> {
        self.choices(id, title, &["Off", "On"], usize::from(value))
    }
    fn input(&mut self, id: usize, title: &str, value: &str) -> Result<()> {
        self.row_label(title)?;
        self.edit(id, value, [410, 1000])
    }
    fn field(&self, id: usize) -> HWND {
        self.fields
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.h)
            .unwrap_or(null_mut())
    }
    fn val(&self, id: usize) -> String {
        text(self.field(id))
    }
    fn idx(&self, id: usize) -> usize {
        unsafe { SendMessageW(self.field(id), CB_GETCURSEL, 0, 0).max(0) as _ }
    }
    fn profile_picker(&mut self, id: usize) -> Result<()> {
        let names = self
            .draft
            .profiles
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>();
        self.row_label("Workflow profile")?;
        self.options(id, &names, self.profile, [410, 1000])?;
        if self.draft.profiles[self.profile].is_default() {
            self.note("Default is read-only. Use Add profile on the Workflows page to make an editable copy.")?;
        }
        Ok(())
    }
}

const CODECS: [Codec; 5] = [Codec::WebP, Codec::Jxl, Codec::Png, Codec::Exr, Codec::Jpeg];
const CODEC_NAMES: [&str; 5] = ["WebP", "JPEG XL", "PNG", "OpenEXR", "JPEG"];
const TASKS: [Task; 12] = [
    Task::Delay,
    Task::Cursor,
    Task::Encode,
    Task::Verify,
    Task::ClipboardImage,
    Task::ConfirmDestination,
    Task::Deliver,
    Task::CopyFiles,
    Task::CopyPaths,
    Task::OpenFile,
    Task::OpenFolder,
    Task::Notify,
];
const TASK_LABELS: [&str; 12] = [
    "Delay capture",
    "Set cursor inclusion",
    "Generate outputs",
    "Verify encoded outputs",
    "Copy paste-compatible image",
    "Confirm destination",
    "Deliver files",
    "Copy saved files",
    "Copy file paths",
    "Open saved file",
    "Open destination folder",
    "Show notification",
];
const PHASES: [&str; 4] = [
    "Before capture",
    "After capture",
    "Before delivery",
    "After delivery",
];
const LOSSES: [Loss; 5] = [
    Loss::ToneMap,
    Loss::Depth,
    Loss::Color,
    Loss::Alpha,
    Loss::Compression,
];
const LOSS_LABELS: [&str; 5] = [
    "HDR tone mapping",
    "Bit-depth reduction",
    "Color-space conversion",
    "Alpha conversion or flattening",
    "Lossy compression",
];
const TIME_SEPARATORS: [TimeSeparator; 2] = [TimeSeparator::Dash, TimeSeparator::Colon];
const TOKENS: [&str; 14] = [
    "{date}",
    "{time}",
    "{zone}",
    "{rfc3339}",
    "{iso8601}",
    "{date:%Y-%m}",
    "{time:%T}",
    "{mode}",
    "{window}",
    "{app}",
    "{display}",
    "{width}",
    "{height}",
    "{counter}",
];
fn index<T: PartialEq>(list: &[T], v: &T) -> usize {
    list.iter().position(|t| t == v).unwrap_or(0)
}
fn task_name(t: Task) -> String {
    format!(
        "{}  ·  {}",
        tr(PHASES[t.phase() as usize]),
        tr(TASK_LABELS[index(&TASKS, &t)])
    )
}
fn add_task(tasks: &mut Vec<Task>, task: Task) {
    if !tasks.contains(&task) {
        let idx = tasks
            .iter()
            .position(|t| {
                t.phase() > task.phase()
                    || (task == Task::ConfirmDestination && *t == Task::Deliver)
                    || (task == Task::Encode && t.phase() == 1)
            })
            .unwrap_or(tasks.len());
        tasks.insert(idx, task);
    }
}
fn toggle_task(list: &mut Vec<Task>, task: Task, on: bool) {
    if on {
        add_task(list, task)
    } else {
        list.retain(|&t| t != task)
    }
}
fn unique_name(base: &str, names: impl Iterator<Item = String>) -> String {
    let used = names.collect::<Vec<_>>();
    (1..)
        .map(|i| format!("{base} {i}"))
        .find(|n| !used.contains(n))
        .unwrap()
}
impl Form {
    fn rebuild(&mut self) -> Result<()> {
        let _update = PageUpdate::begin(self.window.0);
        self.recording = None;
        layout::forget(self.window.0);
        unsafe {
            for f in self.fields.drain(..) {
                DestroyWindow(f.h);
            }
        }
        ACTIVE_PAGE.set(self.page);
        self.profile = self.profile.min(self.draft.profiles.len() - 1);
        unsafe {
            SetWindowTextW(self.title, wide(tr(PAGES[self.page])).as_ptr());
        }
        let d = self.draft.clone();
        let profile = &d.profiles[self.profile];
        match self.page {
            GENERAL => {
                self.choices(
                    200,
                    "App theme",
                    &["System", "Light", "Dark"],
                    d.theme as usize,
                )?;
                self.choices(
                    201,
                    "Language",
                    &["System", "English", "Svenska"],
                    d.language as usize,
                )?;
                self.choices(
                    202,
                    "Text smoothing",
                    &["Grayscale (OLED friendly)", "Windows default"],
                    d.text_smoothing as usize,
                )?;
                self.toggle(203, "Show preview after saving", d.show_save_preview)?;
                self.note("Apply changes to update open Zeuxis windows.")?;
                if self.managed {
                    self.toggle(204, "Automatic updates", d.auto_update)?;
                    self.choices(
                        205,
                        "Check for updates",
                        &["6 hours", "12 hours", "Daily", "Weekly"],
                        d.update_interval as usize,
                    )?;
                    unsafe {
                        EnableWindow(self.field(205), d.auto_update.into());
                    }
                    if !crate::updates::configured() {
                        self.note("This build has no configured update source.")?;
                    }
                } else {
                    self.note("Automatic updates require an installed copy of Zeuxis.")?;
                }
            }
            CHANGELOG => {
                use crate::changelog;
                if let Some(current) = changelog::current() {
                    self.row_label("Release")?;
                    let versions = std::iter::once(tr("All releases"))
                        .chain(changelog::RELEASES.iter().map(|(v, _)| changelog::label(v)))
                        .collect::<Vec<_>>();
                    self.options(705, &versions, current + 1, [410, 1000])?;
                    self.read_only(706, &changelog::changes(current))?;
                } else {
                    self.note("Release history is unavailable for this build.")?;
                }
            }
            ABOUT => {
                self.note("Build information")?;
                self.read_only(701, &crate::about::info())?;
                if crate::about::source().is_some() {
                    self.button(702, "Open matching source code", [0, 1000])?;
                }
                self.note("Licenses")?;
                let entries = crate::about::entries()?;
                self.options(
                    703,
                    &entries.iter().map(|e| e.0.clone()).collect::<Vec<_>>(),
                    0,
                    [0, 1000],
                )?;
                self.read_only(704, &entries[0].1)?;
            }
            CAPTURE => {
                self.choices(
                    210,
                    "Multi-screen captures",
                    &[
                        "Combine when exact",
                        "Always one image",
                        "Always per display",
                        "Disable multi-screen captures",
                    ],
                    d.multi as usize,
                )?;
                self.toggle(211, "Region magnifier", d.overlay.magnifier)?;
                self.input(212, "Magnification", &d.overlay.zoom.to_string())?;
                self.toggle(213, "Pixel grid", d.overlay.grid)?;
                self.toggle(214, "Coordinates and dimensions", d.overlay.coordinates)?;
                self.choices(
                    215,
                    "Window framing",
                    &[
                        "Window and title bar",
                        "Client area only",
                        "As shown on screen (with border)",
                    ],
                    d.window_framing as usize,
                )?;
                self.note("As shown on screen includes the visible system border, background and overlapping windows.")?;
                self.choices(
                    216,
                    "Image transparency",
                    &["Auto", "On", "Off"],
                    d.transparency as usize,
                )?;
                self.note("Auto keeps alpha when any pixel is transparent. On always stores an alpha channel. Off uses a black background.")?;
            }
            SHORTCUTS => {
                self.note(
                    "Select a shortcut to record a new combination. Press Escape to cancel.",
                )?;
                let names = d
                    .profiles
                    .iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>();
                for i in 0..5 {
                    self.label(Action::LABELS[i], [0, 420])?;
                    let key = if d.keys[i].is_empty() {
                        tr("Record shortcut")
                    } else {
                        display_chord(&d.keys[i])
                    };
                    self.add(
                        "BUTTON",
                        &key,
                        WS_TABSTOP | BS_OWNERDRAW as u32,
                        220 + i,
                        [420, 820],
                    )?;
                    self.button(230 + i, "Clear", [820, 1000])?;
                    self.label("Workflow profile", [0, 420])?;
                    self.options(240 + i, &names, index(&names, &d.bindings[i]), [420, 1000])?;
                }
            }
            FORMATS => self.formats(profile)?,
            CLIPBOARD => {
                self.profile_picker(250)?;
                self.toggle(
                    251,
                    "Paste-compatible image",
                    profile.tasks.contains(&Task::ClipboardImage),
                )?;
                self.toggle(
                    252,
                    "Include saved file references",
                    profile.tasks.contains(&Task::CopyFiles),
                )?;
                self.toggle(
                    253,
                    "Include saved paths as text",
                    profile.tasks.contains(&Task::CopyPaths),
                )?;
                self.note("Paste publishes a PNG and a Windows bitmap from memory. Multiple displays share one color-managed desktop preview.")?;
                self.loss_options(&profile.clipboard_losses)?;
            }
            NAMING => {
                self.label("Filename and subfolder template", [0, 1000])?;
                self.edit(260, &d.filename, [0, 1000])?;
                self.options(261, &TOKENS.map(String::from), 0, [0, 630])?;
                self.button(262, "Insert token", [630, 1000])?;
                self.choices(
                    264,
                    "Time separator",
                    &["Dash (14-05-09)", "Colon lookalike (14꞉05꞉09)"],
                    index(&TIME_SEPARATORS, &d.time_separator),
                )?;
                self.add(
                    "STATIC",
                    &crate::i18n::dated_preview(),
                    SS_CENTERIMAGE,
                    0,
                    [0, 1000],
                )?;
                self.add("STATIC", "", 0, 263, [0, 1000])?;
                self.preview();
            }
            WORKFLOWS => {
                self.profile_picker(250)?;
                self.button(270, "Add profile", [0, 500])?;
                self.button(271, "Remove profile", [500, 1000])?;
                self.input(272, "Profile name", &profile.name)?;
                let mut names = vec![tr("Default folder")];
                names.extend(d.destinations.iter().map(|v| v.name.clone()));
                self.row_label("Destination")?;
                self.options(
                    273,
                    &names,
                    d.destinations
                        .iter()
                        .position(|v| v.name == profile.destination)
                        .map_or(0, |i| i + 1),
                    [410, 1000],
                )?;
                self.label("Ordered tasks", [0, 1000])?;
                self.task = self.task.min(profile.tasks.len().saturating_sub(1));
                self.options(
                    274,
                    &profile
                        .tasks
                        .iter()
                        .copied()
                        .map(task_name)
                        .collect::<Vec<_>>(),
                    self.task,
                    [0, 1000],
                )?;
                for (i, (id, s)) in [(275, "Move up"), (276, "Move down"), (277, "Remove task")]
                    .iter()
                    .enumerate()
                {
                    self.button(*id, s, [i as i32 * 1000 / 3, (i as i32 + 1) * 1000 / 3])?;
                }
                self.options(
                    278,
                    &TASKS.iter().copied().map(task_name).collect::<Vec<_>>(),
                    0,
                    [0, 700],
                )?;
                self.button(279, "Add task", [700, 1000])?;
                self.input(280, "Capture delay (ms)", &profile.delay_ms.to_string())?;
                self.toggle(281, "Include cursor", profile.include_cursor)?;
                self.note("Generate outputs before verification and delivery. Confirm the destination before delivery. File references, opening files and notifications require delivered files.")?;
            }
            DESTINATIONS => {
                self.label("Default screenshot folder", [0, 1000])?;
                self.edit(290, &d.folder.to_string_lossy(), [0, 795])?;
                self.button(291, "Browse…", [795, 1000])?;
                self.label("Named local folders", [0, 1000])?;
                self.dest = self.dest.min(d.destinations.len().saturating_sub(1));
                self.options(
                    292,
                    &d.destinations
                        .iter()
                        .map(|v| v.name.clone())
                        .collect::<Vec<_>>(),
                    self.dest,
                    [0, 1000],
                )?;
                self.button(293, "Add folder", [0, 500])?;
                self.button(294, "Remove folder", [500, 1000])?;
                if d.destinations.is_empty() {
                    unsafe {
                        EnableWindow(self.field(292), 0);
                        EnableWindow(self.field(294), 0);
                    }
                }
                if let Some(dest) = d.destinations.get(self.dest) {
                    self.input(295, "Destination name", &dest.name)?;
                    self.edit(296, &dest.folder.to_string_lossy(), [0, 795])?;
                    self.button(297, "Browse…", [795, 1000])?;
                }
            }
            _ => unreachable!(),
        }
        // The page is still held offscreen. Theme its new controls before painting.
        let pal = COLORS_USED.get();
        let style = wide(if pal.dark {
            "DarkMode_Explorer"
        } else {
            "Explorer"
        });
        for field in &self.fields {
            unsafe {
                SetWindowTheme(
                    field.h,
                    if pal.contrast { null() } else { style.as_ptr() },
                    null(),
                );
            }
        }
        self.lock_default_controls();
        layout::install(self);
        self.layout();
        self.refresh_accept();
        Ok(())
    }
    fn lock_default_controls(&self) {
        if !self.draft.profiles[self.profile].is_default()
            || !matches!(self.page, WORKFLOWS | FORMATS | CLIPBOARD)
        {
            return;
        }
        for row in self.fields.chunk_by(|_, next| next.x != 0) {
            let has_global_control = row.iter().any(|f| matches!(f.id, 250 | 270 | 301));
            for f in row {
                if !(matches!(f.id, 250 | 270 | 301)
                    || f.label && (f.wrapped || has_global_control))
                {
                    unsafe {
                        if f.label {
                            // A disabled STATIC paints an embossed white shadow even in dark mode.
                            SetWindowLongPtrW(f.h, GWLP_USERDATA, MUTED_LABEL);
                        } else {
                            EnableWindow(f.h, 0);
                        }
                    }
                }
            }
        }
    }
    fn formats(&mut self, p: &Profile) -> Result<()> {
        self.profile_picker(250)?;
        self.choices(
            300,
            "Output preset",
            &[
                "Exact original",
                "Exact original + clipboard image",
                "Custom",
            ],
            p.preset as usize,
        )?;
        self.toggle(301, "Allow OpenEXR fallback", self.draft.exr)?;
        if p.preset != Preset::Custom {
            self.note("The original uses exact WebP, JPEG XL, or PNG, with optional OpenEXR fallback. Choose Custom to edit outputs and encoder options.")?;
            return Ok(());
        }
        self.output = self.output.min(p.outputs.len().saturating_sub(1));
        self.row_label("Output")?;
        self.options(
            302,
            &p.outputs.iter().map(|o| o.name.clone()).collect::<Vec<_>>(),
            self.output,
            [410, 1000],
        )?;
        self.button(303, "Add output", [0, 500])?;
        self.button(304, "Remove output", [500, 1000])?;
        let Some(o) = p.outputs.get(self.output) else {
            return Ok(());
        };
        self.input(305, "Output name", &o.name)?;
        self.choices(
            306,
            "Output target",
            &["Saved file", "Encoded clipboard data"],
            o.target as usize,
        )?;
        self.label("Encoder fallback order", [0, 1000])?;
        self.codec = self.codec.min(o.chain.len().saturating_sub(1));
        let names = o
            .chain
            .iter()
            .map(|c| CODEC_NAMES[index(&CODECS, c)].to_string())
            .collect::<Vec<_>>();
        self.options(307, &names, self.codec, [0, 1000])?;
        for (i, (id, s)) in [
            (308, "Move up"),
            (309, "Move down"),
            (310, "Remove encoder"),
        ]
        .iter()
        .enumerate()
        {
            self.button(*id, s, [i as i32 * 333, (i as i32 + 1) * 333])?;
        }
        self.options(311, &CODEC_NAMES.map(String::from), 0, [0, 700])?;
        self.button(312, "Add encoder", [700, 1000])?;
        self.choices(
            313,
            "Sample depth",
            &[
                "Keep source precision",
                "8-bit integer",
                "16-bit integer",
                "16-bit float",
            ],
            o.depth as usize,
        )?;
        self.choices(
            314,
            "Color space",
            &["Keep source color space", "Convert to sRGB"],
            o.color as usize,
        )?;
        self.choices(
            315,
            "Alpha handling",
            &[
                "Keep source alpha",
                "Straight alpha",
                "Flatten on black",
                "Flatten on white",
            ],
            o.alpha as usize,
        )?;
        let e = &o.encoder;
        if let Some(codec) = o.chain.get(self.codec) {
            self.label(CODEC_NAMES[index(&CODECS, codec)], [0, 1000])?;
            match codec {
                Codec::WebP => {
                    self.toggle(320, "Lossless encoding", e.webp_lossless)?;
                    self.input(321, "Quality (0–100)", &e.webp_quality.to_string())?;
                    self.input(322, "Encoder effort (0–6)", &e.webp_effort.to_string())?;
                }
                Codec::Jxl => {
                    self.toggle(323, "Lossless encoding", e.jxl_lossless)?;
                    self.input(324, "Lossy distance (0.01–25)", &e.jxl_distance.to_string())?;
                    self.input(
                        325,
                        "Encoder effort (lossless 1–11, lossy 1–10)",
                        &e.jxl_effort.to_string(),
                    )?;
                }
                Codec::Png => {
                    self.choices(
                        326,
                        "Compression",
                        &["Default", "Fast", "Best"],
                        e.png_compression as usize,
                    )?;
                    self.choices(
                        327,
                        "Row filter",
                        &["Paeth", "None", "Sub", "Up", "Average"],
                        e.png_filter as usize,
                    )?;
                }
                Codec::Exr => self.choices(
                    328,
                    "Lossless compression",
                    &["ZIP", "None", "RLE", "PIZ"],
                    e.exr_compression as usize,
                )?,
                Codec::Jpeg => {
                    self.input(329, "Quality (0–100)", &e.jpeg_quality.to_string())?;
                    self.choices(
                        330,
                        "Chroma subsampling",
                        &["4:2:0", "4:2:2", "4:4:4"],
                        e.jpeg_subsampling as usize,
                    )?;
                }
            }
        }
        if let Some(c) = o.chain.get(self.codec) {
            self.add("STATIC", "", 0, 331, [0, 1000])?;
            self.format_description(*c);
        }
        self.loss_options(&o.allowed)?;
        Ok(())
    }
    fn format_description(&self, codec: Codec) {
        let desc = match codec {
            Codec::WebP if self.idx(320) == 1 => {
                "Lossless 8-bit WebP preserves eligible RGB and alpha samples."
            }
            Codec::WebP => "Lossy 8-bit WebP can change color samples.",
            Codec::Jxl if self.idx(323) == 1 => {
                "Lossless JPEG XL supports integer and linear half-float samples."
            }
            Codec::Jxl => "JPEG XL distance controls the amount of compression loss.",
            Codec::Png => "PNG stores lossless integer samples and straight alpha.",
            Codec::Exr => "OpenEXR stores lossless linear half-float samples.",
            Codec::Jpeg => {
                "JPEG stores lossy 8-bit color. Transparent pixels need a background color."
            }
        };
        unsafe {
            SetWindowTextW(self.field(331), wide(tr(desc)).as_ptr());
        }
    }
    fn loss_options(&mut self, allowed: &[Loss]) -> Result<()> {
        self.note("Allow these conversions for this output. Zeuxis asks before applying any other required conversion.")?;
        for (i, loss) in LOSSES.iter().enumerate() {
            self.toggle(340 + i, LOSS_LABELS[i], allowed.contains(loss))?;
        }
        Ok(())
    }
    fn read_losses(&self, allowed: &mut Vec<Loss>) {
        allowed.retain(|loss| self.idx(340 + index(&LOSSES, loss)) == 1);
        for (i, loss) in LOSSES.iter().enumerate() {
            if self.idx(340 + i) == 1 && !allowed.contains(loss) {
                allowed.push(*loss);
            }
        }
    }
    fn preview(&self) {
        let result = crate::filename::preview(&self.val(260), TIME_SEPARATORS[self.idx(264)])
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|e| crate::localized_error(&e));
        unsafe {
            SetWindowTextW(self.field(263), wide(result).as_ptr());
        }
    }
}
impl Form {
    fn number<T: std::str::FromStr>(
        &self,
        id: usize,
        label: &str,
        focus_on_error: bool,
    ) -> Result<T> {
        self.val(id).trim().parse().map_err(|_| {
            if focus_on_error {
                unsafe {
                    SetFocus(self.field(id));
                }
            }
            anyhow::anyhow!("{} · {}", tr(label), tr("Enter a valid number."))
        })
    }
    fn page_values(&self, focus_on_error: bool) -> Result<Settings> {
        use crate::frame::Multi;
        let mut d = self.draft.clone();
        if d.profiles[self.profile].is_default()
            && matches!(self.page, WORKFLOWS | FORMATS | CLIPBOARD)
        {
            if self.page == FORMATS {
                d.exr = self.idx(301) != 0;
            }
            return Ok(d);
        }
        let profile = &mut d.profiles[self.profile];
        match self.page {
            GENERAL => {
                d.theme = [Theme::System, Theme::Light, Theme::Dark][self.idx(200)];
                d.language =
                    [Language::System, Language::English, Language::Swedish][self.idx(201)];
                d.text_smoothing = [TextSmoothing::Grayscale, TextSmoothing::System][self.idx(202)];
                d.show_save_preview = self.idx(203) != 0;
                if !self.field(204).is_null() {
                    d.auto_update = self.idx(204) != 0;
                    d.update_interval = zeuxis_distribution::Interval::ALL[self.idx(205)];
                }
            }
            CAPTURE => {
                d.multi = [
                    Multi::CombineWhenExact,
                    Multi::AlwaysOne,
                    Multi::PerDisplay,
                    Multi::Disabled,
                ][self.idx(210)];
                d.overlay.magnifier = self.idx(211) != 0;
                d.overlay.zoom = self.number(212, "Magnification", focus_on_error)?;
                d.overlay.grid = self.idx(213) != 0;
                d.overlay.coordinates = self.idx(214) != 0;
                d.window_framing = [
                    WindowFraming::Window,
                    WindowFraming::Client,
                    WindowFraming::VisibleDesktop,
                ][self.idx(215)];
                d.transparency =
                    [Transparency::Auto, Transparency::On, Transparency::Off][self.idx(216)];
            }
            SHORTCUTS => {
                for i in 0..5 {
                    d.bindings[i] = d.profiles[self.idx(240 + i)].name.clone();
                }
            }
            FORMATS => {
                d.exr = self.idx(301) != 0;
                if profile.preset == Preset::Custom
                    && let Some(o) = profile.outputs.get_mut(self.output)
                {
                    o.name = self.val(305);
                    o.target = [OutputTarget::File, OutputTarget::EncodedClipboard][self.idx(306)];
                    o.depth = [Depth::Source, Depth::U8, Depth::U16, Depth::F16][self.idx(313)];
                    o.color = [ColorMode::Source, ColorMode::Srgb][self.idx(314)];
                    o.alpha = [
                        AlphaMode::Source,
                        AlphaMode::Straight,
                        AlphaMode::Black,
                        AlphaMode::White,
                    ][self.idx(315)];
                    let e = &mut o.encoder;
                    match o.chain.get(self.codec) {
                        Some(Codec::WebP) => {
                            e.webp_lossless = self.idx(320) != 0;
                            e.webp_quality = self.number(321, "WebP quality", focus_on_error)?;
                            e.webp_effort = self.number(322, "WebP effort", focus_on_error)?;
                        }
                        Some(Codec::Jxl) => {
                            e.jxl_lossless = self.idx(323) != 0;
                            e.jxl_distance =
                                self.number(324, "JPEG XL distance", focus_on_error)?;
                            e.jxl_effort = self.number(325, "JPEG XL effort", focus_on_error)?;
                        }
                        Some(Codec::Png) => {
                            e.png_compression = [
                                PngCompression::Default,
                                PngCompression::Fast,
                                PngCompression::Best,
                            ][self.idx(326)];
                            e.png_filter = [
                                PngFilter::Paeth,
                                PngFilter::None,
                                PngFilter::Sub,
                                PngFilter::Up,
                                PngFilter::Average,
                            ][self.idx(327)];
                        }
                        Some(Codec::Exr) => {
                            e.exr_compression = [
                                ExrCompression::Zip,
                                ExrCompression::None,
                                ExrCompression::Rle,
                                ExrCompression::Piz,
                            ][self.idx(328)]
                        }
                        Some(Codec::Jpeg) => {
                            e.jpeg_quality = self.number(329, "JPEG quality", focus_on_error)?;
                            e.jpeg_subsampling =
                                [Subsampling::S420, Subsampling::S422, Subsampling::S444]
                                    [self.idx(330)];
                        }
                        None => (),
                    }
                    self.read_losses(&mut o.allowed);
                }
            }
            CLIPBOARD => {
                let image = self.idx(251) != 0;
                if image != profile.tasks.contains(&Task::ClipboardImage) {
                    toggle_task(&mut profile.tasks, Task::ClipboardImage, image);
                    if profile.preset != Preset::Custom {
                        profile.preset = if image {
                            Preset::OriginalAndClipboard
                        } else {
                            Preset::Exact
                        };
                    }
                }
                toggle_task(&mut profile.tasks, Task::CopyFiles, self.idx(252) != 0);
                toggle_task(&mut profile.tasks, Task::CopyPaths, self.idx(253) != 0);
                self.read_losses(&mut profile.clipboard_losses);
            }
            NAMING => {
                d.filename = self.val(260);
                d.time_separator = TIME_SEPARATORS[self.idx(264)];
            }
            WORKFLOWS => {
                let old = profile.name.clone();
                profile.name = self.val(272);
                if profile.is_default() {
                    if focus_on_error {
                        unsafe {
                            SetFocus(self.field(272));
                        }
                    }
                    anyhow::bail!("{}", tr("The default workflow is read-only"));
                }
                if profile.name != old {
                    for b in &mut d.bindings {
                        if *b == old {
                            b.clone_from(&profile.name);
                        }
                    }
                }
                profile.destination = self
                    .idx(273)
                    .checked_sub(1)
                    .map(|i| d.destinations[i].name.clone())
                    .unwrap_or_default();
                profile.delay_ms = self.number(280, "Capture delay (ms)", focus_on_error)?;
                profile.include_cursor = self.idx(281) != 0;
            }
            DESTINATIONS => {
                d.folder = self.val(290).into();
                if let Some(dest) = d.destinations.get_mut(self.dest) {
                    let old = dest.name.clone();
                    dest.name = self.val(295);
                    dest.folder = self.val(296).into();
                    if dest.name != old {
                        for p in &mut d.profiles {
                            if p.destination == old {
                                p.destination.clone_from(&dest.name);
                            }
                        }
                    }
                }
            }
            ABOUT | CHANGELOG => (),
            _ => unreachable!(),
        }
        Ok(d)
    }
    pub fn read(&mut self) -> Result<()> {
        self.draft = self.page_values(true)?;
        Ok(())
    }
    pub fn dirty(&self) -> bool {
        self.page_values(false)
            .map_or(true, |values| values != self.original)
    }
    fn refresh_accept(&self) {
        // Invalid text is still an edit. Validate it and focus the field on Apply.
        let dirty = self.dirty();
        for id in [APPLY, OK] {
            unsafe {
                EnableWindow(GetDlgItem(self.window.0, id as i32), dirty.into());
            }
        }
    }
    pub fn handle(&mut self, msg: &MSG) -> Result<bool> {
        if self.font_dpi != unsafe { GetDpiForWindow(self.window.0) } {
            self.dpi_changed()?;
            layout::install(self);
            self.layout();
        }
        if msg.message == WM_HOTKEY && self.recording.is_some() {
            let vk = (msg.lParam as u32 >> 16) & 65535;
            let mods = msg.lParam as u32 & 65535;
            if vk != 0 {
                self.finish_chord(vk, mods)?;
            }
            return Ok(true);
        }
        if let Some(idx) = self.recording {
            let button = self.field(220 + idx);
            if unsafe { GetFocus() } != button {
                self.stop_recording();
            } else if matches!(
                msg.message,
                WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP
            ) {
                let vk = msg.wParam as u32;
                if vk == VK_ESCAPE as u32 {
                    self.stop_recording();
                    return Ok(true);
                }
                let mut mods = 0;
                for (v, flag) in [
                    (VK_CONTROL, MOD_CONTROL),
                    (VK_SHIFT, MOD_SHIFT),
                    (VK_MENU, MOD_ALT),
                    (VK_LWIN, MOD_WIN),
                    (VK_RWIN, MOD_WIN),
                ] {
                    if unsafe { GetKeyState(v as i32) } < 0 {
                        mods |= flag;
                    }
                }
                let modifier = matches!(
                    vk as u16,
                    VK_CONTROL
                        | VK_SHIFT
                        | VK_MENU
                        | VK_LWIN
                        | VK_RWIN
                        | VK_LCONTROL
                        | VK_RCONTROL
                        | VK_LSHIFT
                        | VK_RSHIFT
                        | VK_LMENU
                        | VK_RMENU
                );
                if modifier {
                    let chord = modifiers(mods).join("+");
                    let prompt = if chord.is_empty() {
                        tr("Press a shortcut…")
                    } else {
                        format!("{chord}+…")
                    };
                    unsafe {
                        SetWindowTextW(button, wide(prompt).as_ptr());
                    }
                } else if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    self.finish_chord(vk, mods)?;
                }
                return Ok(true);
            }
        }
        if msg.hwnd != self.window.0 {
            return Ok(false);
        }
        match msg.message {
            REFLOW => {
                self.layout();
            }
            COLORS => {
                self.appearance(&self.original);
            }
            SCROLL => {
                let how = msg.wParam as i32 & 65535;
                let mut r = RECT::default();
                unsafe {
                    GetClientRect(self.content, &mut r);
                }
                let line = scaled(self.window.0, 38);
                let current = self.scroll.get();
                self.scroll.set(match how {
                    SB_LINEUP => current - line,
                    SB_LINEDOWN => current + line,
                    SB_PAGEUP => current - r.bottom,
                    SB_PAGEDOWN => current + r.bottom,
                    SB_THUMBTRACK | SB_THUMBPOSITION => ((msg.wParam >> 16) & 65535) as i32,
                    SB_TOP => 0,
                    SB_BOTTOM => i32::MAX,
                    _ => current,
                });
                self.layout();
            }
            EVENT => {
                let id = msg.wParam & 65535;
                let notification = (msg.wParam >> 16) as u32;
                if matches!(id, APPLY | OK) {
                    return Ok(unsafe {
                        IsWindowEnabled(GetDlgItem(self.window.0, id as i32)) == 0
                    });
                }
                if id == CANCEL {
                    return Ok(false);
                }
                if (NAV..NAV + PAGES.len()).contains(&id) {
                    self.read()?;
                    self.page = id - NAV;
                    self.scroll.set(0);
                    self.rebuild()?;
                } else if self.field(id) == msg.lParam as HWND && !self.field(id).is_null() {
                    if (notification == EN_CHANGE && id == 260)
                        || (notification == CBN_SELCHANGE && id == 264)
                    {
                        self.preview();
                        self.layout();
                    } else if notification == CBN_SELCHANGE || notification == BN_CLICKED {
                        self.command(id, notification)?;
                    }
                    if matches!(notification, EN_CHANGE | CBN_SELCHANGE | BN_CLICKED) {
                        self.refresh_accept();
                    }
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn stop_recording(&mut self) {
        if let Some(idx) = self.recording.take() {
            let value = &self.draft.keys[idx];
            let label = if value.is_empty() {
                tr("Record shortcut")
            } else {
                display_chord(value)
            };
            unsafe {
                SetWindowTextW(self.field(220 + idx), wide(label).as_ptr());
            }
        }
    }
    fn finish_chord(&mut self, vk: u32, mods: u32) -> Result<()> {
        let Some(idx) = self.recording else {
            return Ok(());
        };
        let Some(main) = key_name(vk) else {
            self.stop_recording();
            anyhow::bail!("{}", tr("Unsupported shortcut key"))
        };
        let mut parts = modifiers(mods);
        parts.push(&main);
        let chord = parts.join("+");
        self.stop_recording();
        key(&chord)?;
        self.draft.keys[idx] = chord.clone();
        unsafe {
            SetWindowTextW(self.field(220 + idx), wide(display_chord(&chord)).as_ptr());
        }
        self.refresh_accept();
        Ok(())
    }
    fn command(&mut self, id: usize, n: u32) -> Result<()> {
        if unsafe { IsWindowEnabled(self.field(id)) } == 0 {
            return Ok(());
        }
        if id == 204 && n == CBN_SELCHANGE {
            unsafe {
                EnableWindow(self.field(205), (self.idx(204) != 0).into());
            }
            return Ok(());
        }
        if id == 702 {
            if let Some(url) = crate::about::source() {
                crate::output::launch(std::path::Path::new(&url))?;
            }
            return Ok(());
        }
        if id == 703 && n == CBN_SELCHANGE {
            let value = &crate::about::entries()?[self.idx(703)].1;
            let value = value.replace("\r\n", "\n").replace('\n', "\r\n");
            unsafe {
                SetWindowTextW(self.field(704), wide(value).as_ptr());
            }
            return Ok(());
        }
        if id == 705 && n == CBN_SELCHANGE {
            unsafe {
                SetWindowTextW(
                    self.field(706),
                    wide(crate::changelog::selection(self.idx(705))).as_ptr(),
                );
            }
            return Ok(());
        }
        if (220..225).contains(&id) {
            self.stop_recording();
            self.recording = Some(id - 220);
            unsafe {
                SetFocus(self.field(id));
                SetWindowTextW(self.field(id), wide(tr("Press a shortcut…")).as_ptr());
            }
            return Ok(());
        }
        if (230..235).contains(&id) {
            self.draft.keys[id - 230].clear();
            self.stop_recording();
            unsafe {
                SetWindowTextW(self.field(id - 10), wide(tr("Record shortcut")).as_ptr());
            }
            return Ok(());
        }
        if id == 262 {
            let token = TOKENS[self.idx(261)];
            let h = self.field(260);
            unsafe {
                SendMessageW(h, EM_REPLACESEL, 1, wide(token).as_ptr() as _);
                SetFocus(h);
            }
            return Ok(());
        }
        if matches!(id, 291 | 297) {
            if let Some(path) = folder(self.window.0) {
                unsafe {
                    SetWindowTextW(self.field(id - 1), wide(path).as_ptr());
                }
            }
            return Ok(());
        }
        if matches!(id, 320 | 323) && n == CBN_SELCHANGE {
            self.format_description(if id == 320 { Codec::WebP } else { Codec::Jxl });
            return Ok(());
        }
        let selector = matches!(id, 250 | 274 | 292 | 300 | 302 | 307);
        let editing = matches!(id,270|271|275..=277|279|293|294|303|304|308..=310|312);
        if !(selector && n == CBN_SELCHANGE || editing && n == BN_CLICKED) {
            return Ok(());
        }
        self.read()?;
        let p = &self.draft.profiles[self.profile];
        match id {
            250 => {
                self.profile = self.idx(250);
                self.output = 0;
                self.codec = 0;
                self.task = 0;
                self.scroll.set(0);
            }
            270 => {
                let name = unique_name(
                    &tr("Workflow"),
                    self.draft.profiles.iter().map(|v| v.name.clone()),
                );
                self.profile = self.draft.profiles.len();
                self.draft.profiles.push(Profile { name, ..p.clone() });
                self.task = 0;
            }
            271 => {
                ensure!(
                    self.draft.profiles.len() > 1,
                    "{}",
                    tr("Keep at least one workflow profile.")
                );
                let old = self.draft.profiles.remove(self.profile);
                let default = self.draft.profiles[0].name.clone();
                for b in &mut self.draft.bindings {
                    if *b == old.name {
                        b.clone_from(&default);
                    }
                }
                self.profile = 0;
                self.task = 0;
            }
            274 => {
                self.task = self.idx(274);
                return Ok(());
            }
            275 | 276 => {
                let dest = if id == 275 {
                    self.task.checked_sub(1)
                } else {
                    self.task.checked_add(1)
                };
                if let Some(dest) = dest.filter(|&i| i < p.tasks.len()) {
                    ensure!(
                        p.tasks[self.task].phase() == p.tasks[dest].phase(),
                        "{}",
                        tr("Tasks can move within their stage.")
                    );
                    self.draft.profiles[self.profile]
                        .tasks
                        .swap(self.task, dest);
                    self.task = dest;
                }
            }
            277 => {
                if self.task < p.tasks.len() {
                    self.draft.profiles[self.profile].tasks.remove(self.task);
                }
            }
            279 => {
                let t = TASKS[self.idx(278)];
                add_task(&mut self.draft.profiles[self.profile].tasks, t);
                self.task = index(&self.draft.profiles[self.profile].tasks, &t);
            }
            292 => {
                self.dest = self.idx(292);
            }
            293 => {
                let name = unique_name(
                    &tr("Folder"),
                    self.draft.destinations.iter().map(|v| v.name.clone()),
                );
                self.dest = self.draft.destinations.len();
                self.draft.destinations.push(Destination {
                    name,
                    folder: self.draft.folder.clone(),
                });
            }
            294 => {
                if !self.draft.destinations.is_empty() {
                    let old = self.draft.destinations.remove(self.dest);
                    for p in &mut self.draft.profiles {
                        if p.destination == old.name {
                            p.destination.clear();
                        }
                    }
                }
            }
            300 => {
                let preset =
                    [Preset::Exact, Preset::OriginalAndClipboard, Preset::Custom][self.idx(300)];
                let p = &mut self.draft.profiles[self.profile];
                p.preset = preset;
                if preset != Preset::Custom {
                    toggle_task(
                        &mut p.tasks,
                        Task::ClipboardImage,
                        preset == Preset::OriginalAndClipboard,
                    );
                    add_task(&mut p.tasks, Task::Encode);
                    add_task(&mut p.tasks, Task::Deliver);
                }
                self.codec = 0;
            }
            302 => {
                self.output = self.idx(302);
                self.codec = 0;
            }
            303 => {
                let name = unique_name(&tr("Output"), p.outputs.iter().map(|v| v.name.clone()));
                self.output = p.outputs.len();
                self.draft.profiles[self.profile].outputs.push(FileOutput {
                    name,
                    ..Default::default()
                });
                self.codec = 0;
            }
            304 => {
                if !p.outputs.is_empty() {
                    self.draft.profiles[self.profile]
                        .outputs
                        .remove(self.output);
                }
                self.codec = 0;
            }
            307 => {
                self.codec = self.idx(307);
            }
            308..=310 => {
                let chain = &mut self.draft.profiles[self.profile].outputs[self.output].chain;
                if !chain.is_empty() {
                    if id == 310 {
                        chain.remove(self.codec);
                    } else {
                        let dest = if id == 308 {
                            self.codec.saturating_sub(1)
                        } else {
                            (self.codec + 1).min(chain.len() - 1)
                        };
                        chain.swap(self.codec, dest);
                        self.codec = dest;
                    }
                }
            }
            312 => {
                let c = CODECS[self.idx(311)];
                let chain = &mut self.draft.profiles[self.profile].outputs[self.output].chain;
                if !chain.contains(&c) {
                    chain.push(c);
                }
                self.codec = index(chain, &c);
            }
            _ => (),
        }
        self.rebuild()?;
        let focus = self.field(id);
        if !focus.is_null() {
            unsafe {
                SetFocus(focus);
            }
        }
        Ok(())
    }
    pub fn focus_error(&mut self, page: usize, id: usize) -> Result<()> {
        if self.page != page {
            self.page = page;
            self.scroll.set(0);
            self.rebuild()?;
        }
        let h = self.field(id);
        if !h.is_null() {
            self.scroll_into_view(h);
            unsafe {
                SetFocus(h);
            }
        }
        Ok(())
    }
    pub fn show_invalid(&mut self, err: &str) -> Result<()> {
        let e = err.to_lowercase();
        if e.contains("shortcut") || e.contains("snabbtangent") || e.contains("kortkommando") {
            let idx = self
                .draft
                .keys
                .iter()
                .position(|k| !k.is_empty() && e.contains(&k.to_lowercase()))
                .unwrap_or(0);
            self.focus_error(SHORTCUTS, 220 + idx)?;
        } else if e.contains("zoom") {
            self.focus_error(CAPTURE, 212)?
        } else if e.contains("folder") {
            let slot = self
                .draft
                .destinations
                .iter()
                .position(|v| !v.folder.is_absolute());
            if let Some(i) = slot {
                self.dest = i;
                self.page = DESTINATIONS;
                self.rebuild()?;
            }
            self.focus_error(DESTINATIONS, if slot.is_some() { 296 } else { 290 })?
        } else if e.contains("template") || e.contains("filename") || e.contains("token") {
            self.focus_error(NAMING, 260)?
        } else if e.contains("name") {
            fn invalid<'a>(names: impl Iterator<Item = &'a str>) -> Option<usize> {
                let mut seen = std::collections::HashSet::new();
                names.enumerate().find_map(|(i, s)| {
                    (s.trim().is_empty() || s.trim() != s || !seen.insert(s.to_lowercase()))
                        .then_some(i)
                })
            }
            if let Some(i) = invalid(self.draft.profiles.iter().map(|p| p.name.as_str())) {
                self.profile = i;
                self.page = WORKFLOWS;
                self.rebuild()?;
                self.focus_error(WORKFLOWS, 272)?;
            } else if let Some(i) = invalid(self.draft.destinations.iter().map(|d| d.name.as_str()))
            {
                self.dest = i;
                self.page = DESTINATIONS;
                self.rebuild()?;
                self.focus_error(DESTINATIONS, 295)?;
            } else if let Some((i, j)) =
                self.draft.profiles.iter().enumerate().find_map(|(i, p)| {
                    invalid(p.outputs.iter().map(|o| o.name.as_str())).map(|j| (i, j))
                })
            {
                self.profile = i;
                self.output = j;
                self.page = FORMATS;
                self.rebuild()?;
                self.focus_error(FORMATS, 305)?;
            }
        } else if e.contains("task") || e.contains("delivery") || e.contains("generating") {
            self.focus_error(WORKFLOWS, 274)?
        } else if e.contains("quality")
            || e.contains("effort")
            || e.contains("encoder")
            || e.contains("distance")
        {
            let mut id = 307;
            if let Some((p, o, codec, field)) =
                self.draft.profiles.iter().enumerate().find_map(|(pi, p)| {
                    p.outputs.iter().enumerate().find_map(|(oi, o)| {
                        if o.validate().is_ok() {
                            return None;
                        }
                        let enc = &o.encoder;
                        let (codec, field) = if enc.webp_quality > 100 {
                            (Codec::WebP, 321)
                        } else if enc.webp_effort > 6 {
                            (Codec::WebP, 322)
                        } else if !(0.01..=25.0).contains(&enc.jxl_distance) {
                            (Codec::Jxl, 324)
                        } else if !enc.valid_jxl_effort() {
                            (Codec::Jxl, 325)
                        } else if enc.jpeg_quality > 100 {
                            (Codec::Jpeg, 329)
                        } else {
                            (Codec::WebP, 307)
                        };
                        Some((pi, oi, index(&o.chain, &codec), field))
                    })
                })
            {
                self.profile = p;
                self.output = o;
                self.codec = codec;
                self.page = FORMATS;
                self.rebuild()?;
                id = field;
            }
            self.focus_error(FORMATS, id)?
        }
        Ok(())
    }
    pub fn committed(&mut self, s: &Settings) -> Result<()> {
        let new_font = s.text_smoothing != self.original.text_smoothing;
        self.original = s.clone();
        self.draft = s.clone();
        let _update = PageUpdate::begin(self.window.0);
        if new_font {
            self.dpi_changed()?;
        } else {
            self.appearance(s);
        }
        self.retranslate();
        self.rebuild()
    }
    fn scroll_into_view(&self, control: HWND) {
        unsafe {
            let mut rect = RECT::default();
            GetWindowRect(control, &mut rect);
            MapWindowPoints(null_mut(), self.content, (&raw mut rect).cast(), 2);
            let mut pane = RECT::default();
            GetClientRect(self.content, &mut pane);
            let shift = rect.top.min(0) + (rect.bottom - pane.bottom).max(0);
            if shift != 0 {
                self.scroll.set(self.scroll.get() + shift);
                self.layout();
            }
        }
    }
    pub fn navigation(&mut self, msg: &MSG) -> bool {
        if msg.hwnd != self.window.0 && unsafe { IsChild(self.window.0, msg.hwnd) } == 0 {
            return false;
        }
        // Let the open native list consume Escape and Enter before the dialog
        // handles those keys as Cancel and OK.
        if msg.message == WM_KEYDOWN
            && matches!(msg.wParam as u16, VK_ESCAPE | VK_RETURN)
            && self.fields.iter().any(|f| f.combo && f.h == msg.hwnd)
            && unsafe { SendMessageW(msg.hwnd, CB_GETDROPPEDSTATE, 0, 0) } != 0
        {
            return false;
        }
        if msg.message == WM_KEYDOWN && msg.wParam == usize::from(VK_ESCAPE) {
            unsafe {
                PostMessageW(self.window.0, EVENT, CANCEL, 0);
            }
            return true;
        }
        if msg.message == WM_KEYDOWN && msg.wParam == usize::from(VK_RETURN) {
            let focused = unsafe { GetFocus() };
            let mut class = [0u16; 32];
            let n = unsafe { GetClassNameW(focused, class.as_mut_ptr(), 32) };
            if String::from_utf16_lossy(&class[..n as usize]).eq_ignore_ascii_case("button") {
                unsafe {
                    SendMessageW(focused, BM_CLICK, 0, 0);
                }
                return true;
            }
        }
        let handled = unsafe { IsDialogMessageW(self.window.0, msg) != 0 };
        if handled {
            let h = unsafe { GetFocus() };
            if self.fields.iter().any(|w| w.h == h) {
                self.scroll_into_view(h);
            }
        }
        handled
    }
}
fn modifiers(mods: u32) -> Vec<&'static str> {
    [
        (MOD_CONTROL, "Ctrl"),
        (MOD_ALT, "Alt"),
        (MOD_SHIFT, "Shift"),
        (MOD_WIN, "Win"),
    ]
    .into_iter()
    .filter_map(|(flag, s)| (mods & flag != 0).then_some(s))
    .collect()
}
