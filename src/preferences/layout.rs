// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use std::{cell::RefCell, rc::Rc};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};

pub(super) const CONTROL_HEIGHT: i32 = 32;
const GAP: i32 = 8;

fn edit_frame(h: HWND, dc: HDC) {
    unsafe {
        let mut outer = RECT::default();
        GetWindowRect(h, &mut outer);
        let mut client = RECT::default();
        GetClientRect(h, &mut client);
        MapWindowPoints(h, null_mut(), (&raw mut client).cast(), 2);
        let x = outer.left;
        let y = outer.top;
        OffsetRect(&mut client, -x, -y);
        OffsetRect(&mut outer, -x, -y);
        let saved = SaveDC(dc);
        ExcludeClipRect(dc, client.left, client.top, client.right, client.bottom);
        let pal = COLORS_USED.get();
        let edge = if GetFocus() == h {
            pal.accent
        } else if pal.contrast {
            pal.text
        } else if pal.dark {
            theme::rgb(91, 94, 99)
        } else {
            theme::rgb(179, 183, 188)
        };
        paint_rect(dc, &outer, edge);
        InflateRect(&mut outer, -scaled(h, 1), -scaled(h, 1));
        paint_rect(
            dc,
            &outer,
            if IsWindowEnabled(h) != 0 {
                pal.surface
            } else {
                pal.background
            },
        );
        RestoreDC(dc, saved);
    }
}

// Single-line EDIT places its caret and text at the top of its client rect.
// Inset that rect, keeping native editing, selection and accessibility.
unsafe extern "system" fn edit_proc(
    h: HWND,
    msg: u32,
    w: usize,
    l: isize,
    id: usize,
    _: usize,
) -> isize {
    unsafe {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(h, Some(edit_proc), id);
        }
        let result = DefSubclassProc(h, msg, w, l);
        if msg == WM_NCCALCSIZE && l != 0 {
            // A RECT is also the first member of NCCALCSIZE_PARAMS.
            let rect = &mut *(l as *mut RECT);
            let border = scaled(h, 1);
            InflateRect(rect, -border, -border);
            let dc = GetDC(h);
            let old = SelectObject(dc, SendMessageW(h, WM_GETFONT, 0, 0) as _);
            let mut tm = TEXTMETRICW::default();
            if GetTextMetricsW(dc, &mut tm) != 0 {
                rect.top += ((rect.bottom - rect.top - tm.tmHeight) / 2).max(0);
            }
            SelectObject(dc, old);
            ReleaseDC(h, dc);
        } else if msg == WM_NCPAINT {
            let dc = GetWindowDC(h);
            if !dc.is_null() {
                edit_frame(h, dc);
                ReleaseDC(h, dc);
            }
        } else if msg == WM_PRINT && l as i32 & PRF_NONCLIENT != 0 {
            edit_frame(h, w as HDC);
        } else if matches!(msg, WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE) {
            RedrawWindow(h, null(), null_mut(), RDW_INVALIDATE | RDW_FRAME);
        }
        result
    }
}

pub(super) fn center_edit(h: HWND) -> Result<()> {
    ensure!(
        unsafe { SetWindowSubclass(h, Some(edit_proc), 1, 0) } != 0,
        "Could not align the edit control"
    );
    Ok(())
}

// A stable, read-only snapshot for WM_SIZE, including during USER32's modal
// resize loop. The window procedure never borrows the mutable settings draft.
struct PageLayout {
    form: HWND,
    pane: HWND,
    title: HWND,
    sidebar: Vec<HWND>,
    footer: Vec<HWND>,
    fields: Vec<Item>,
    sidebar_label_width: i32,
    scroll: Rc<Cell<i32>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<PageLayout>>> = const { RefCell::new(None) };
}

pub(super) fn install(form: &Form) {
    let mut longest = 0;
    unsafe {
        let dc = GetDC(form.window.0);
        let old = SelectObject(dc, form.font.0 as _);
        for button in &form.sidebar {
            let name: Vec<_> = text(*button).encode_utf16().collect();
            let extent = typography::measure(*button, dc, &name, 1_000_000, DT_SINGLELINE);
            longest = longest.max(extent.cx);
        }
        SelectObject(dc, old);
        ReleaseDC(form.window.0, dc);
    }
    CURRENT.set(Some(Rc::new(PageLayout {
        form: form.window.0,
        pane: form.content,
        title: form.title,
        sidebar: form.sidebar.clone(),
        footer: form.footer.clone(),
        fields: form.fields.clone(),
        sidebar_label_width: longest,
        scroll: Rc::clone(&form.scroll),
    })));
}

pub(super) fn forget(h: HWND) {
    CURRENT.with_borrow_mut(|layout| {
        if layout.as_ref().is_some_and(|v| v.form == h) {
            *layout = None;
        }
    });
}

pub(super) fn resize(h: HWND) {
    let layout = CURRENT.with_borrow(Clone::clone);
    if let Some(layout) = layout.filter(|layout| layout.form == h) {
        layout.arrange();
    }
}

impl PageLayout {
    fn arrange(&self) {
        unsafe {
            let p = |v| scaled(self.form, v);
            let mut r = RECT::default();
            GetClientRect(self.form, &mut r);
            let side =
                (self.sidebar_label_width + p(64)).clamp(p(160), (r.right * 29 / 100).max(p(160)));
            let spacing = p(44).min((r.bottom - p(16)) / self.sidebar.len() as i32);
            for (i, item) in self.sidebar.iter().enumerate() {
                position(
                    *item,
                    p(8),
                    p(16) + i as i32 * spacing,
                    side - p(16),
                    spacing - p(5),
                );
            }
            let x = side + p(15);
            let width = (r.right - x - p(18)).max(1);
            position(self.title, x, p(14), width, p(43));
            let pane_height = (r.bottom - p(125)).max(1);
            position(self.pane, x, p(63), width, pane_height);
            for (i, b) in self.footer.iter().enumerate() {
                position(
                    *b,
                    r.right - p(316) + p(i as i32 * 100),
                    r.bottom - p(47),
                    p(90),
                    p(32),
                );
            }

            let dc = GetDC(self.pane);
            let sample = self.fields.first().map_or(self.title, |field| field.h);
            let old = SelectObject(dc, SendMessageW(sample, WM_GETFONT, 0, 0) as _);
            let (mut items, mut height) = self.measure(dc, width);
            if height > pane_height {
                let bar = GetSystemMetricsForDpi(SM_CXVSCROLL, GetDpiForWindow(self.pane));
                (items, height) = self.measure(dc, (width - bar).max(1));
            }
            SelectObject(dc, old);
            ReleaseDC(self.pane, dc);
            let scroll = self.scroll.get().clamp(0, (height - pane_height).max(0));
            self.scroll.set(scroll);
            let info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as _,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: height.saturating_sub(1),
                nPage: pane_height as _,
                nPos: scroll,
                ..Default::default()
            };
            SetScrollInfo(self.pane, SB_VERT, &info, 1);
            for (field, bounds) in self.fields.iter().zip(items) {
                let height = bounds.bottom - bounds.top;
                position(
                    field.h,
                    bounds.left,
                    bounds.top - scroll,
                    bounds.right - bounds.left,
                    if field.combo { p(220) } else { height },
                );
                if field.combo {
                    combo::size_face(field.h, height);
                }
            }
        }
    }

    fn measure(&self, dc: HDC, width: i32) -> (Vec<RECT>, i32) {
        let p = |v| scaled(self.form, v);
        let gap = p(GAP);
        let control = p(CONTROL_HEIGHT);
        let mut top = 0;
        let mut boxes = Vec::with_capacity(self.fields.len());
        for row in self.fields.chunk_by(|_, next| next.x != 0) {
            let first = row[0];
            let split = first.end;
            let stacked = first.label
                && row.len() > 1
                && (width < p(500)
                    || text_extent(dc, first.h, width, DT_SINGLELINE).right
                        > width * split / 1000 - gap);
            let mut bottom = top;
            for field in row {
                let mut left = field.x;
                let mut right = field.end;
                if stacked {
                    if field.x == 0 {
                        right = 1000;
                    } else {
                        left = (left - split) * 1000 / (1000 - split);
                        right = (right - split) * 1000 / (1000 - split);
                    }
                }
                // Equal gaps between adjacent columns, with flush page edges.
                let left = width * left / 1000 + if left > 0 { gap / 2 } else { 0 };
                let right = width * right / 1000 - if right < 1000 { gap - gap / 2 } else { 0 };
                let height = if field.id == 701 {
                    p(146)
                } else if matches!(field.id, 704 | 706) {
                    p(259)
                } else if field.label && (field.wrapped || row.len() == 1 || stacked) {
                    text_extent(dc, field.h, (right - left).max(1), DT_WORDBREAK)
                        .bottom
                        .max(p(20))
                } else {
                    control
                };
                bottom = top + height;
                boxes.push(RECT {
                    left,
                    right,
                    top,
                    bottom,
                });
                if stacked && field.x == 0 {
                    top = bottom + p(4);
                }
            }
            top = bottom + gap;
        }
        (boxes, top.saturating_sub(gap))
    }
}

fn text_extent(dc: HDC, h: HWND, width: i32, flags: u32) -> RECT {
    let value: Vec<_> = text(h).encode_utf16().collect();
    let size = typography::measure(h, dc, &value, width, flags);
    RECT {
        right: size.cx,
        bottom: size.cy,
        ..Default::default()
    }
}
