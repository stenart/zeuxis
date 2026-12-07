// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    capture, codec,
    frame::{Frame, Rect},
    overlay,
    settings::{WindowFraming, wide},
    winui::window,
};
use anyhow::{Context, Result, ensure};
use std::{
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmFlush, Gdi::*},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

fn translucent_popup(bounds: Rect) -> Result<crate::winui::Window> {
    unsafe {
        let w = 120;
        let h = 60;
        let popup = window(
            "STATIC",
            "Zeuxis transparency fixture",
            WS_POPUP,
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            [bounds.x, bounds.y, w, h],
            null_mut(),
        )?;
        let dc = CreateCompatibleDC(null_mut());
        ensure!(!dc.is_null(), "Test memory DC unavailable");
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut p = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut p, null_mut(), 0);
        ensure!(!bitmap.is_null(), "Test bitmap unavailable");
        let old = SelectObject(dc, bitmap);
        for (y, row) in std::slice::from_raw_parts_mut(p.cast::<u8>(), (w * h * 4) as usize)
            .chunks_exact_mut(w as usize * 4)
            .enumerate()
        {
            for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let alpha = [0, 128, 255][x / 40];
                pixel.copy_from_slice(&[0, if y % 4 == 0 { alpha / 2 } else { 0 }, alpha, alpha]);
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as _,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as _,
        };
        let ok = UpdateLayeredWindow(
            popup.0,
            null_mut(),
            &POINT {
                x: bounds.x,
                y: bounds.y,
            },
            &SIZE { cx: w, cy: h },
            dc,
            &POINT::default(),
            0,
            &blend,
            ULW_ALPHA,
        );
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        ensure!(ok != 0, "Could not show alpha fixture");
        ensure!(
            SetWindowPos(
                popup.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW
            ) != 0
                && IsWindowVisible(popup.0) != 0,
            "Could not show layered fixture"
        );
        DwmFlush();
        Ok(popup)
    }
}
fn pixel(f: &Frame, x: usize, y: usize) -> &[u8] {
    let n = f.color.stride();
    let i = (y * f.bounds.width() + x) * n;
    &f.pixels[i..i + n]
}
fn rgb(f: &Frame, x: usize, y: usize) -> [f32; 3] {
    let p = pixel(f, x, y);
    match f.color {
        crate::frame::Color::ScRgb => {
            [0, 2, 4].map(|i| exr::prelude::f16::from_le_bytes([p[i], p[i + 1]]).to_f32())
        }
        crate::frame::Color::Sdr(_) => [2, 1, 0].map(|i| f32::from(p[i]) / 255.),
    }
}
#[test]
#[ignore = "captures a decorated test window on the interactive desktop"]
fn window_framing_preserves_client_and_visible_border() -> Result<()> {
    use windows_sys::Win32::Graphics::Dwm::*;
    let _runtime = capture::Apartment::new()?;
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let monitor = &capture::monitors()?[0];
    const CLASS: &str = "Zeuxis.WindowFramingFixture";
    crate::winui::class(
        CLASS,
        Some(DefWindowProcW),
        unsafe { GetStockObject(WHITE_BRUSH) } as _,
    )?;
    let decorated = window(
        CLASS,
        "Zeuxis window framing fixture",
        WS_OVERLAPPEDWINDOW,
        WS_EX_TOPMOST,
        [monitor.bounds.x + 60, monitor.bounds.y + 60, 360, 220],
        null_mut(),
    )?;
    let border = |rgb: u32| unsafe {
        assert!(
            DwmSetWindowAttribute(
                decorated.0,
                DWMWA_BORDER_COLOR as _,
                (&raw const rgb).cast(),
                4
            ) >= 0
        );
        DwmFlush();
    };
    border(0x00ff00ff);
    unsafe {
        ShowWindow(decorated.0, SW_SHOWNOACTIVATE);
        ensure!(
            RedrawWindow(
                decorated.0,
                null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_UPDATENOW
            ) != 0,
            "Could not paint decorated window fixture"
        );
        DwmFlush();
    }
    let hwnd = decorated.0 as isize;
    let geometry = capture::visible_window(hwnd)?;
    let isolated = capture::capture_window(hwnd, false, WindowFraming::Window)?;
    let client = capture::capture_window(hwnd, false, WindowFraming::Client)?;
    assert_eq!(isolated.bounds, geometry.visible);
    assert_eq!(client.bounds, geometry.client);
    assert!(client.bounds.y > isolated.bounds.y);
    assert!(
        client.pixels == isolated.crop(geometry.client)?.pixels,
        "Client capture must match the isolated window crop"
    );
    let target = overlay::windows()
        .into_iter()
        .find(|w| w.id == hwnd)
        .context("Missing test window")?;
    assert_eq!(
        target.geometry.selection(WindowFraming::Client),
        client.bounds
    );
    assert_eq!(
        target.geometry.selection(WindowFraming::VisibleDesktop),
        isolated.bounds
    );

    // WGC may deliver a composition from before ShowWindow or DwmSetWindowAttribute
    // even after DwmFlush. Observe our actual fixture in a bounded series of frames.
    let wait_displayed = |label, matches: &dyn Fn(&Frame) -> bool| -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            unsafe { DwmFlush() };
            let frozen = capture::capture_monitor(monitor, false)?;
            let displayed = frozen.crop(geometry.visible)?;
            if matches(&displayed) {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "WGC did not show the test window's {label}"
            );
        }
    };
    let top_border = |frame: &Frame, magenta: bool| {
        [1, 2, 3].into_iter().all(|i| {
            let [r, g, b] = rgb(frame, frame.bounds.width() * i / 4, 0);
            if magenta {
                r.min(b) > g * 1.5 + 0.05
            } else {
                g > r.max(b) * 1.5 + 0.05
            }
        })
    };
    wait_displayed("magenta border", &|f| top_border(f, true))?;
    border(0x0000ff00);
    wait_displayed("green border", &|f| top_border(f, false))?;
    // Overlaps belong to the explicitly screen-composed framing option. HWND
    // and client modes must continue to deliver the unobstructed window pixels.
    let cover_bounds = Rect {
        x: client.bounds.x + 30,
        y: client.bounds.y + 30,
        right: client.bounds.x + 150,
        bottom: client.bounds.y + 90,
    };
    let _cover = translucent_popup(cover_bounds)?;
    wait_displayed("layered popup over the white client", &|f| {
        let x = (cover_bounds.x - f.bounds.x) as usize;
        let y = (cover_bounds.y - f.bounds.y) as usize;
        // The fixture has three 40px bands. Its opaque band is solid red on
        // these scanlines; the fully transparent band reveals the white client.
        [21, 25].into_iter().all(|row| {
            let [r, g, b] = rgb(f, x + 100, y + row);
            let white = rgb(f, x + 20, y + row);
            r > g.max(b) * 2. + 0.1 && white.iter().all(|c| *c > 0.5)
        })
    })?;
    let unobstructed = capture::capture_window(hwnd, false, WindowFraming::Client)?;
    let original_patch = client.crop(cover_bounds)?;
    let isolated_patch = unobstructed.crop(cover_bounds)?;
    assert!(
        original_patch.pixels == isolated_patch.pixels,
        "Isolated client pixels behind the red popup changed: {:?} to {:?}",
        rgb(&original_patch, 100, 21),
        rgb(&isolated_patch, 100, 21)
    );
    println!(
        "Verified window {:?}, client {:?}, and on-screen border and occluder pixels",
        isolated.bounds, client.bounds
    );
    Ok(())
}
#[test]
#[ignore = "creates a transparent test window and briefly opens the live selection overlay"]
fn live_alpha_transient_and_frozen_selection() -> Result<()> {
    let _runtime = capture::Apartment::new()?;
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitors = capture::monitors()?;
    let m = monitors.first().context("No display")?;
    let r = Rect {
        x: m.bounds.x + 150,
        y: m.bounds.y + 150,
        right: m.bounds.x + 270,
        bottom: m.bounds.y + 210,
    };
    let popup = translucent_popup(r)?;
    let direct = capture::capture_window(popup.0 as isize, false, WindowFraming::Window)?;
    // The fixture is a known 8-bit GDI DIB. Exercise the SDR WGC/readback
    // path independently of the electrical signal driving the physical panel.
    let sdr = capture::window_frame(
        popup.0 as isize,
        crate::frame::Color::Sdr(None),
        false,
        WindowFraming::Window,
    )?;
    let band = sdr.crop(Rect {
        x: sdr.bounds.x + 80,
        ..sdr.bounds
    })?;
    let webp = codec::encode(&band)?;
    ensure!(
        webp.ext == "webp",
        "Opaque 8-bit fixture did not choose WebP"
    );
    let path = std::path::absolute("target/qualification")?
        .join(format!("sdr-window-{}.webp", crate::settings::unique()));
    crate::settings::publish(&path, &webp.bytes, false)?;
    codec::verify(&band, &std::fs::read(&path)?, webp.ext)?;
    println!("Verified SDR WGC fixture {}", path.display());
    let encoded = codec::encode(&direct)?;
    codec::verify(&direct, &encoded.bytes, encoded.ext)?;
    let alpha = |x| {
        let p = pixel(&direct, x, 30);
        u16::from_le_bytes([p[6], p[7]])
    };
    let a = [alpha(20), alpha(60), alpha(100)];
    println!("Windows window alpha (binary16): {a:04x?}");
    ensure!(
        a[0] == 0 && a[1] > 0 && a[1] < 0x3c00 && a[2] == 0x3c00,
        "Windows did not deliver the fixture's transparent, translucent and opaque bands"
    );
    let frozen = capture::freeze(&monitors, false)?;
    let marked = frozen[0].crop(r)?;
    drop(popup);
    unsafe {
        DwmFlush();
    }
    let after = capture::capture_monitor(m, false)?.crop(r)?;
    ensure!(
        marked.pixels != after.pixels,
        "Transient popup did not change the captured desktop"
    );
    let pid = std::process::id();
    let ui_thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let input = thread::spawn(move || {
        for _ in 0..300 {
            unsafe {
                let canvas = FindWindowW(wide("Zeuxis.Selection").as_ptr(), null());
                let bar = FindWindowW(wide("Zeuxis.Tools").as_ptr(), null());
                let mut owner = 0;
                GetWindowThreadProcessId(canvas, &mut owner);
                if owner == pid && !bar.is_null() && IsWindowVisible(bar) != 0 {
                    SendMessageW(GetDlgItem(bar, 2), BM_CLICK, 0, 0);
                    PostMessageW(canvas, WM_KEYDOWN, 13, 0);
                    return;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        unsafe {
            PostThreadMessageW(ui_thread, WM_QUIT, 0, 0);
        }
    });
    let selection = overlay::select(
        &monitors,
        &frozen,
        &[],
        false,
        crate::frame::Multi::AlwaysOne,
        &crate::settings::Settings::default(),
    )?;
    input.join().unwrap();
    ensure!(
        matches!(selection, overlay::Selection::Region(_, _)),
        "Toolbar confirmation failed"
    );
    let exported = frozen[0].crop(r)?;
    let file = codec::encode(&exported)?;
    codec::verify(&marked, &file.bytes, file.ext)?;
    println!(
        "Frozen desktop crop retained the dismissed popup after the Direct2D overlay was drawn."
    );
    capture::release_resources();
    Ok(())
}

#[test]
#[ignore = "opens and answers OpenEXR consent dialogs using an isolated settings directory"]
fn openexr_consent_and_retry_same_frame() -> Result<()> {
    use crate::{
        frame::{Alpha, Color},
        output,
        settings::Settings,
    };
    if std::env::var_os("ZEUXIS_TEST_EXR_CHILD").is_none() {
        let dir = std::path::absolute("target/qualification")?.join(crate::settings::unique());
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "windows_tests::openexr_consent_and_retry_same_frame",
                "--nocapture",
            ])
            .env("ZEUXIS_SETTINGS_DIR", dir)
            .env("ZEUXIS_TEST_EXR_CHILD", "1")
            .status()?;
        ensure!(status.success(), "OpenEXR consent test failed");
        return Ok(());
    }
    let _runtime = capture::Apartment::new()?;
    let mut prefs = Settings::load()?;
    // This binary is a test harness. The separate preview integration test
    // exercises the helper in the real executable.
    prefs.show_save_preview = false;
    prefs.folder = std::env::var_os("ZEUXIS_SETTINGS_DIR")
        .context("Missing isolated config")?
        .into();
    let f = Frame::new(
        Rect {
            x: 0,
            y: 0,
            right: 1,
            bottom: 1,
        },
        Color::ScRgb,
        Alpha::Associated,
        [0x7e23u16, 0xfc00, 0x8000, 0x3800]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect(),
        0,
    )?;
    for button in [2, 100] {
        let click = thread::spawn(move || {
            for _ in 0..500 {
                unsafe {
                    let h = FindWindowW(wide("#32770").as_ptr(), wide("Zeuxis").as_ptr());
                    let mut pid = 0;
                    GetWindowThreadProcessId(h, &mut pid);
                    if pid == std::process::id() && IsWindowVisible(h) != 0 {
                        SendMessageW(
                            h,
                            windows_sys::Win32::UI::Controls::TDM_CLICK_BUTTON as _,
                            button,
                            0,
                        );
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            panic!("OpenEXR dialog did not appear")
        });
        let files = output::save(vec![f.clone()], &mut prefs, true, true)?;
        click.join().unwrap();
        ensure!(
            files.len() == usize::from(button == 100) && Settings::load()?.exr == (button == 100),
            "Fallback consent or persistence mismatch"
        );
    }
    ensure!(
        output::save(vec![f], &mut prefs, true, false)?.len() == 1,
        "Automatic OpenEXR retry failed"
    );
    Ok(())
}
