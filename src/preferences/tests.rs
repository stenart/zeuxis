// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use windows_sys::Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId};

struct PrivateDesktop {
    previous: HDESK,
    desktop: HDESK,
}

impl PrivateDesktop {
    fn enter() -> Result<Self> {
        unsafe {
            let previous = GetThreadDesktop(GetCurrentThreadId());
            let desktop = CreateDesktopW(
                wide(format!("ZeuxisSettings-{}", unique())).as_ptr(),
                null(),
                null(),
                0,
                DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                null(),
            );
            ensure!(
                !desktop.is_null(),
                "CreateDesktopW: {}",
                std::io::Error::last_os_error()
            );
            let guard = Self { previous, desktop };
            ensure!(
                SetThreadDesktop(desktop) != 0,
                "SetThreadDesktop: {}",
                std::io::Error::last_os_error()
            );
            Ok(guard)
        }
    }
}
impl Drop for PrivateDesktop {
    fn drop(&mut self) {
        unsafe {
            SetThreadDesktop(self.previous);
            CloseDesktop(self.desktop);
        }
    }
}

fn pump(form: &mut Form) -> Result<()> {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            if !form.handle(&msg)? && !form.navigation(&msg) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    Ok(())
}
fn click(form: &mut Form, parent: HWND, id: usize) -> Result<()> {
    unsafe {
        SendMessageW(GetDlgItem(parent, id as _), BM_CLICK, 0, 0);
    }
    pump(form)
}
fn change(form: &mut Form, id: usize, value: &str) -> Result<()> {
    unsafe {
        SetWindowTextW(form.field(id), wide(value).as_ptr());
    }
    pump(form)
}
fn select(form: &mut Form, id: usize, index: usize) -> Result<()> {
    let field = form.field(id);
    unsafe {
        assert_ne!(SendMessageW(field, CB_SETCURSEL, index, 0), -1);
        SendMessageW(
            form.content,
            WM_COMMAND,
            id | (CBN_SELCHANGE as usize) << 16,
            field as _,
        );
    }
    pump(form)
}
fn accepts(form: &Form, expected: bool) {
    for id in [OK, APPLY] {
        assert_eq!(
            unsafe { IsWindowEnabled(GetDlgItem(form.window.0, id as _)) != 0 },
            expected,
            "page {} button {id}",
            form.page
        );
    }
}
fn bounds(h: HWND, relative_to: HWND) -> RECT {
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(h, &mut rect);
        MapWindowPoints(null_mut(), relative_to, (&raw mut rect).cast(), 2);
        rect
    }
}

#[test]
#[ignore = "opens native settings on a private Win32 desktop"]
fn live_resize_destinations_and_dirty_state() -> Result<()> {
    let _desktop = PrivateDesktop::enter()?;
    let _apt = crate::capture::Apartment::new()?;
    register_classes()?;
    let mut settings = Settings::default();
    // A user can customize tasks independently of a preset and grant consent
    // in any order. Navigating through these pages must preserve both.
    settings.profiles[0].clipboard_losses = vec![LOSSES[3], LOSSES[0]];
    let mut form = Form::with_installation(&settings, true, GENERAL)?;
    let h = form.window.0;
    let pane = form.content;
    pump(&mut form)?;
    for page in 0..PAGES.len() {
        click(&mut form, h, NAV + page)?;
        accepts(&form, false);
        let resize = |width, height| unsafe {
            SetWindowPos(
                h,
                null_mut(),
                0,
                0,
                scaled(h, width),
                scaled(h, height),
                SWP_NOMOVE | SWP_NOZORDER,
            );
        };
        resize(1150, 800);
        let wide = bounds(pane, h);
        let wide_ok = bounds(unsafe { GetDlgItem(h, OK as _) }, h);
        let row_height = scaled(h, layout::CONTROL_HEIGHT);
        for field in form.fields.iter().filter(|f| !f.label) {
            let b = bounds(field.h, pane);
            let expected = match field.id {
                701 => scaled(h, 146),
                704 | 706 => scaled(h, 259),
                _ => row_height,
            };
            assert_eq!(b.bottom - b.top, expected, "height of field {}", field.id);
        }
        if page == GENERAL {
            assert!(bounds(form.field(200), pane).left > 0);
            let gap = scaled(h, 8);
            for id in 200..203 {
                assert_eq!(
                    bounds(form.field(id + 1), pane).top - bounds(form.field(id), pane).bottom,
                    gap
                );
            }
        }
        resize(660, 470);
        // No message pumping here: WM_SIZE must reflow controls synchronously.
        let narrow = bounds(pane, h);
        let narrow_ok = bounds(unsafe { GetDlgItem(h, OK as _) }, h);
        assert!(wide.right - wide.left > narrow.right - narrow.left + scaled(h, 250));
        assert!(wide_ok.top > narrow_ok.top + scaled(h, 200));
        if page == GENERAL {
            let rows: Vec<_> = form
                .fields
                .windows(2)
                .filter(|pair| pair[0].id == 0 && pair[1].combo)
                .collect();
            assert_eq!(rows.len(), 6);
            for row in rows {
                let label = bounds(row[0].h, pane);
                let control = bounds(row[1].h, pane);
                assert_eq!(control.left, 0);
                assert!(label.bottom + scaled(h, 2) <= control.top);
            }
        }
        if page == FORMATS || page == CLIPBOARD {
            assert_eq!(form.page_values(false)?, settings);
        }
    }

    assert_eq!(form.page, CHANGELOG);
    if let Some(i) = crate::changelog::current() {
        assert_eq!(form.idx(705), i + 1);
        assert_eq!(form.val(706), crate::changelog::changes(i));
        let other = crate::changelog::RELEASES.len() - 1;
        select(&mut form, 705, other + 1)?;
        assert_eq!(form.val(706), crate::changelog::changes(other));
        select(&mut form, 705, 0)?;
        assert!(
            form.val(706)
                .contains(&crate::changelog::label(env!("CARGO_PKG_VERSION")))
        );
        accepts(&form, false);
    }
    click(&mut form, h, NAV + GENERAL)?;
    assert_eq!(form.idx(205), 2);
    for i in 0..4 {
        select(&mut form, 205, i)?;
        assert_eq!(
            form.page_values(false)?.update_interval,
            zeuxis_distribution::Interval::ALL[i]
        );
    }
    select(&mut form, 205, 2)?;
    select(&mut form, 204, 0)?;
    assert_eq!(unsafe { IsWindowEnabled(form.field(205)) }, 0);
    accepts(&form, true);
    select(&mut form, 204, 1)?;
    accepts(&form, false);
    click(&mut form, h, NAV + DESTINATIONS)?;
    assert_eq!(unsafe { IsWindowEnabled(form.field(294)) }, 0);
    click(&mut form, pane, 293)?;
    accepts(&form, true);
    change(&mut form, 295, "Desktop capture archive")?;
    click(&mut form, h, NAV + GENERAL)?;
    accepts(&form, true);
    click(&mut form, h, NAV + DESTINATIONS)?;
    assert_eq!(form.val(295), "Desktop capture archive");
    click(&mut form, pane, 294)?;
    accepts(&form, false);

    click(&mut form, h, NAV + NAMING)?;
    let original_template = form.val(260);
    for token in ["{zone}", "{rfc3339}", "{iso8601}"] {
        change(&mut form, 260, "")?;
        select(
            &mut form,
            261,
            TOKENS.iter().position(|value| *value == token).unwrap(),
        )?;
        click(&mut form, pane, 262)?;
        assert_eq!(form.val(260), token);
    }
    select(&mut form, 264, 1)?;
    assert!(form.val(263).contains('꞉'));
    click(&mut form, h, NAV + GENERAL)?;
    click(&mut form, h, NAV + NAMING)?;
    assert_eq!(form.idx(264), 1);
    assert_eq!(form.val(260), "{iso8601}");
    select(&mut form, 264, 0)?;
    assert!(!form.val(263).contains('꞉'));
    change(&mut form, 260, &original_template)?;
    accepts(&form, false);
    click(&mut form, h, NAV + DESTINATIONS)?;

    click(&mut form, h, NAV + ABOUT)?;
    assert!(form.val(701).contains(env!("CARGO_PKG_VERSION")));
    assert!(form.val(704).contains("Mozilla Public License"));
    select(&mut form, 703, 1)?;
    assert!(!form.val(704).is_empty());
    accepts(&form, false);
    click(&mut form, h, NAV + DESTINATIONS)?;
    let original_folder = form.val(290);
    change(&mut form, 290, "D:\\Scratch")?;
    accepts(&form, true);
    change(&mut form, 290, &original_folder)?;
    accepts(&form, false);
    click(&mut form, h, NAV + CAPTURE)?;
    let saved_zoom = form.val(212);
    change(&mut form, 212, "")?;
    accepts(&form, true);
    change(&mut form, 212, &saved_zoom)?;
    accepts(&form, false);
    select(&mut form, 215, 1)?;
    select(&mut form, 216, 2)?;
    let capture_options = form.page_values(false)?;
    assert_eq!(capture_options.window_framing, WindowFraming::Client);
    assert_eq!(capture_options.transparency, Transparency::Off);
    accepts(&form, true);
    select(&mut form, 215, 0)?;
    select(&mut form, 216, 0)?;
    accepts(&form, false);
    click(&mut form, h, NAV + GENERAL)?;
    select(&mut form, 202, 1)?;
    accepts(&form, true);
    form.read()?;
    let committed = form.draft.clone();
    form.committed(&committed)?;
    accepts(&form, false);
    let mut font = LOGFONTW::default();
    assert_ne!(
        unsafe {
            GetObjectW(
                form.font.0,
                size_of::<LOGFONTW>() as _,
                (&raw mut font).cast(),
            )
        },
        0
    );
    assert_eq!(font.lfQuality as u32, TextSmoothing::System.gdi_quality());

    click(&mut form, h, NAV + WORKFLOWS)?;
    let builtin = form.draft.profiles[0].clone();
    for (page, locked) in [
        (WORKFLOWS, vec![271, 272, 273, 274, 275, 279, 280, 281]),
        (FORMATS, vec![300]),
        (CLIPBOARD, vec![251, 252, 253, 340, 344]),
    ] {
        form.page = page;
        form.rebuild()?;
        assert_ne!(unsafe { IsWindowVisible(pane) }, 0);
        // A complete composed page is ready before the normal message pump
        // resumes. Native children have no pending first-frame work.
        assert_eq!(unsafe { GetUpdateRect(form.field(250), null_mut(), 0) }, 0);
        assert_ne!(unsafe { IsWindowEnabled(form.field(250)) }, 0);
        for id in locked {
            assert_eq!(
                unsafe { IsWindowEnabled(form.field(id)) },
                0,
                "enabled field {id}"
            );
        }
        if page == FORMATS {
            assert_ne!(unsafe { IsWindowEnabled(form.field(301)) }, 0);
        }
        form.read()?;
        assert_eq!(form.draft.profiles[0], builtin);
    }
    click(&mut form, h, NAV + WORKFLOWS)?;
    click(&mut form, pane, 270)?;
    let mut expected_copy = builtin.clone();
    expected_copy.name.clone_from(&form.draft.profiles[1].name);
    assert_eq!(form.draft.profiles[1], expected_copy);
    assert_ne!(unsafe { IsWindowEnabled(form.field(272)) }, 0);
    change(&mut form, 272, "My workflow")?;
    click(&mut form, h, NAV + FORMATS)?;
    assert_ne!(unsafe { IsWindowEnabled(form.field(300)) }, 0);
    assert_eq!(form.draft.profiles[1].name, "My workflow");
    select(&mut form, 250, 0)?;
    assert_eq!(unsafe { IsWindowEnabled(form.field(300)) }, 0);
    select(&mut form, 250, 1)?;
    assert_ne!(unsafe { IsWindowEnabled(form.field(300)) }, 0);
    assert_eq!(form.draft.profiles[0], builtin);
    select(&mut form, 300, Preset::Custom as usize)?;
    form.draft.profiles[1].outputs[0].encoder.jxl_lossless = false;
    form.draft.profiles[1].outputs[0].encoder.jxl_effort = 11;
    let err = form.draft.profiles[1].outputs[0].validate().unwrap_err();
    form.show_invalid(&err.to_string())?;
    assert_eq!(unsafe { GetFocus() }, form.field(325));
    Ok(())
}
