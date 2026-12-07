// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    Action,
    i18n::{self, tr},
    settings::Settings,
    theme,
};
use crate::{
    capture::{self, Monitor},
    frame::{Frame, Multi, Rect},
    render::{Graphics, Scene},
    winui::*,
};
use anyhow::{Context, Result, ensure};
#[path = "toolbar.rs"]
mod toolbar;
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::{Controls::DRAWITEMSTRUCT, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const ACTION: u32 = WM_APP + 10;
const LAYOUT: u32 = WM_APP + 11;
fn prepare_popup(h: HWND) {
    unsafe {
        let disabled = 1i32;
        DwmSetWindowAttribute(
            h,
            DWMWA_TRANSITIONS_FORCEDISABLED as _,
            (&disabled as *const i32).cast(),
            size_of::<i32>() as _,
        );
        SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Screen,
    All,
    Window,
    Area,
}
#[derive(Clone, Copy)]
pub struct WindowTarget {
    pub id: isize,
    pub pid: u32,
    pub geometry: capture::WindowGeometry,
}
pub enum Selection {
    Region(Rect, Action),
    Window(WindowTarget),
    Cancel,
    Restart,
}
pub fn windows() -> Vec<WindowTarget> {
    unsafe extern "system" fn collect(h: HWND, data: isize) -> i32 {
        unsafe {
            if IsWindowVisible(h) == 0
                || IsIconic(h) != 0
                || h == GetShellWindow()
                || GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
            {
                return 1;
            }
            let Ok(geometry) = capture::visible_window(h as isize) else {
                return 1;
            };
            let mut pid = 0;
            GetWindowThreadProcessId(h, &mut pid);
            (*(data as *mut Vec<WindowTarget>)).push(WindowTarget {
                id: h as isize,
                pid,
                geometry,
            });
            1
        }
    }
    let mut out = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut out as *mut _ as _) };
    out
}
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe {
        match m {
            WM_DRAWITEM => {
                toolbar::paint(&*(l as *const DRAWITEMSTRUCT));
                1
            }
            WM_COMMAND => {
                PostMessageW(h, ACTION, w & 0xffff, 0);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, ACTION, 9, 0);
                0
            }
            WM_DISPLAYCHANGE => {
                PostMessageW(h, LAYOUT, 0, 0);
                0
            }
            WM_ERASEBKGND => {
                if GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CLIPCHILDREN != 0 {
                    toolbar::erase(h, w as _);
                }
                1
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}
fn region(start: POINT, mut end: POINT, limit: Option<Rect>) -> Rect {
    if let Some(r) = limit {
        end.x = end.x.clamp(r.x, r.right - 1);
        end.y = end.y.clamp(r.y, r.bottom - 1)
    }
    Rect {
        x: start.x.min(end.x),
        y: start.y.min(end.y),
        right: start.x.max(end.x).saturating_add(1),
        bottom: start.y.max(end.y).saturating_add(1),
    }
}
pub fn select(
    monitors: &[Monitor],
    frames: &[Frame],
    targets: &[WindowTarget],
    area_only: bool,
    multi: Multi,
    settings: &Settings,
) -> Result<Selection> {
    unsafe {
        class("Zeuxis.Selection", Some(proc), null_mut())?;
        class("Zeuxis.Tools", Some(proc), null_mut())?;
        crate::trace("overlay renderer starting");
        let graphics = Graphics::new()?;
        let mut surfaces = Vec::new();
        for f in frames {
            let r = f.bounds;
            let win = window(
                "Zeuxis.Selection",
                &tr("Zeuxis selection"),
                WS_POPUP,
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                [r.x, r.y, r.width() as _, r.height() as _],
                null_mut(),
            )?;
            prepare_popup(win.0);
            let surface = graphics.surface(win.0 as _, f)?;
            surfaces.push((surface, win));
        }
        crate::trace("frozen surfaces uploaded");
        let mut p = capture::pointer()?;
        let active = monitors
            .iter()
            .position(|m| m.bounds.contains(p.x, p.y))
            .unwrap_or(0);
        let front = surfaces[active].1.0;
        let mut appearance = settings.clone();
        let mut palette = theme::palette(&appearance);
        let mut bar = if area_only {
            None
        } else {
            Some(toolbar::Toolbar::new(
                front,
                monitors[active].bounds,
                multi != Multi::Disabled,
                palette,
            )?)
        };
        if capture::monitors()? != monitors {
            return Ok(Selection::Restart);
        }
        let desktop = monitors
            .iter()
            .map(|m| m.bounds)
            .reduce(Rect::union)
            .context("No monitors")?;
        let mut mode = Mode::Area;
        let mut anchor: Option<POINT> = None;
        let selected = |mode: Mode, p: POINT, start: Option<POINT>| -> Option<Rect> {
            match mode {
                Mode::Screen => monitors
                    .iter()
                    .find(|m| m.bounds.contains(p.x, p.y))
                    .map(|m| m.bounds),
                Mode::All => Some(desktop),
                Mode::Window => targets
                    .iter()
                    .find(|w| w.geometry.visible.contains(p.x, p.y))
                    .map(|w| w.geometry.selection(settings.window_framing)),
                Mode::Area => start.map(|a| {
                    region(
                        a,
                        p,
                        if multi == Multi::Disabled {
                            monitors
                                .iter()
                                .find(|m| m.bounds.contains(a.x, a.y))
                                .map(|m| m.bounds)
                        } else {
                            None
                        },
                    )
                }),
            }
        };
        let mut previous = Scene {
            selection: None,
            cursor: appearance.overlay.magnifier.then_some((p.x, p.y)),
        };
        for (i, (s, _)) in surfaces.iter().enumerate() {
            s.draw(
                monitors[i].bounds,
                previous,
                &appearance.overlay,
                palette,
                surfaces.iter().map(|(s, _)| s),
            )?;
        }
        graphics.commit()?;
        graphics.wait_for_first_frame()?;
        for (_, w) in &surfaces {
            ShowWindow(w.0, SW_SHOWNOACTIVATE);
        }
        SetForegroundWindow(front);
        SetFocus(front);
        if let Some(w) = &bar {
            w.show()?;
        }
        crate::trace("overlay ready");
        loop {
            let mut msg = MSG::default();
            let status = GetMessageW(&mut msg, null_mut(), 0, 0);
            ensure!(status >= 0, "Cannot receive overlay input");
            if status == 0 {
                return Ok(Selection::Cancel);
            }
            let on_canvas = surfaces.iter().any(|(_, w)| w.0 == msg.hwnd);
            let preference_change = msg.message == crate::preferences::appearance_message();
            let color_change = preference_change
                || matches!(
                    msg.message,
                    WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE
                );
            if color_change {
                if preference_change && let Ok(updated) = Settings::load() {
                    appearance = updated;
                }
                i18n::set_language(appearance.language);
                palette = theme::palette(&appearance);
                if let Some(w) = &mut bar {
                    w.refresh(palette, mode as usize)?;
                }
            }
            let action = match msg.message {
                LAYOUT => return Ok(Selection::Restart),
                ACTION => Some(msg.wParam),
                WM_KEYDOWN | WM_SYSKEYDOWN => match msg.wParam as u16 {
                    VK_ESCAPE => return Ok(Selection::Cancel),
                    0x31..=0x34 if !area_only => Some(msg.wParam - 0x30),
                    VK_RETURN if on_canvas && mode != Mode::Area => Some(6),
                    _ => None,
                },
                _ => None,
            };
            if let Some(n) = action {
                match n {
                    1 => mode = Mode::Screen,
                    2 if multi != Multi::Disabled => mode = Mode::All,
                    3 => mode = Mode::Window,
                    4 => mode = Mode::Area,
                    5 | 9 => return Ok(Selection::Cancel),
                    _ => (),
                }
                if n != 6 {
                    anchor = None;
                    ReleaseCapture();
                    if let Some(w) = &bar {
                        w.select(palette, mode as usize);
                    }
                }
            }
            if matches!(msg.message, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP) {
                let mut client = POINT {
                    x: (msg.lParam as i16) as i32,
                    y: ((msg.lParam >> 16) as i16) as i32,
                };
                ClientToScreen(msg.hwnd, &mut client);
                // Mouse-message client coordinates are signed 16-bit. MSG.pt also
                // covers unusually wide virtual desktops during a captured drag.
                p = if client.x.abs_diff(msg.pt.x) > 32767 || client.y.abs_diff(msg.pt.y) > 32767 {
                    msg.pt
                } else {
                    client
                };
            }
            if on_canvas
                && msg.message == WM_LBUTTONDOWN
                && mode == Mode::Area
                && monitors.iter().any(|m| m.bounds.contains(p.x, p.y))
            {
                anchor = Some(p);
                SetCapture(msg.hwnd);
            }
            if (on_canvas && msg.message == WM_LBUTTONUP) || action == Some(6) {
                if mode == Mode::Window {
                    if let Some(w) = targets
                        .iter()
                        .find(|w| w.geometry.visible.contains(p.x, p.y))
                    {
                        return Ok(Selection::Window(*w));
                    }
                } else if let Some(r) = selected(mode, p, anchor) {
                    let action = match mode {
                        Mode::Screen => Action::Screen,
                        Mode::All => Action::All,
                        Mode::Area => Action::Area,
                        Mode::Window => unreachable!(),
                    };
                    return Ok(Selection::Region(r, action));
                }
            }
            let next = Scene {
                selection: selected(mode, p, anchor),
                cursor: (mode == Mode::Area && appearance.overlay.magnifier).then_some((p.x, p.y)),
            };
            if next != previous || color_change {
                let mut changed = false;
                for (i, (s, _)) in surfaces.iter().enumerate() {
                    let dirty = if color_change {
                        Some(monitors[i].bounds)
                    } else {
                        s.damage(previous, next, &appearance.overlay)
                    };
                    if let Some(dirty) = dirty {
                        s.draw(
                            dirty,
                            next,
                            &appearance.overlay,
                            palette,
                            surfaces.iter().map(|(s, _)| s),
                        )?;
                        changed = true;
                    }
                }
                if changed {
                    graphics.commit()?;
                }
                previous = next;
            }
            if action.is_none() {
                if let Some(w) = &bar
                    && msg.message == WM_KEYDOWN
                {
                    if on_canvas && msg.wParam as u16 == VK_TAB {
                        SetFocus(GetDlgItem(w.window.0, mode as i32 + 1));
                        continue;
                    }
                    if (msg.hwnd == w.window.0 || IsChild(w.window.0, msg.hwnd) != 0)
                        && IsDialogMessageW(w.window.0, &msg) != 0
                    {
                        continue;
                    }
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
