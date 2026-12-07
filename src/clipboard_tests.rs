// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    frame::{Frame, Rect},
    settings::wide,
};
use anyhow::{Result, ensure};
use std::{
    process::Command,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::GENERIC_ALL,
    System::{DataExchange::*, Memory::*, Ole::CF_DIBV5, StationsAndDesktops::*},
};

/// Each window station owns a clipboard. Running both halves in a private
/// station allows the interactive user to copy and paste throughout the test.
#[test]
#[ignore = "checks clipboard ownership across process exit on a private window station"]
fn clipboard_survives_writer_exit() -> Result<()> {
    let run = |stage: &str, station: &str| -> Result<()> {
        let status = Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "clipboard_tests::clipboard_survives_writer_exit",
                "--nocapture",
            ])
            .env("ZEUXIS_STATION_TEST", stage)
            .env("ZEUXIS_PRIVATE_STATION", station)
            .status()?;
        ensure!(status.success(), "Clipboard process failed");
        Ok(())
    };
    let Ok(stage) = std::env::var("ZEUXIS_STATION_TEST") else {
        return run(
            "reader",
            &format!("ZeuxisClipboard-{}", crate::settings::unique()),
        );
    };
    let name = std::env::var("ZEUXIS_PRIVATE_STATION")?;
    let writer = stage == "writer";
    unsafe {
        if std::env::var_os("ZEUXIS_TEST_REPLACE_CLIPBOARD").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            let station = if writer {
                OpenWindowStationW(wide(&name).as_ptr(), 0, GENERIC_ALL)
            } else {
                CreateWindowStationW(wide(&name).as_ptr(), 0, GENERIC_ALL, null())
            };
            ensure!(
                !station.is_null(),
                "Could not create or open a private station ({}). Set ZEUXIS_TEST_REPLACE_CLIPBOARD=1 to run on the interactive clipboard.",
                std::io::Error::last_os_error()
            );
            ensure!(
                SetProcessWindowStation(station) != 0,
                "Selecting private station: {}",
                std::io::Error::last_os_error()
            );
            let desktop = if writer {
                OpenDesktopW(wide("Clipboard").as_ptr(), 0, 0, GENERIC_ALL)
            } else {
                CreateDesktopW(
                    wide("Clipboard").as_ptr(),
                    null(),
                    null(),
                    0,
                    GENERIC_ALL,
                    null(),
                )
            };
            ensure!(
                !desktop.is_null() && SetThreadDesktop(desktop) != 0,
                "Private desktop: {}",
                std::io::Error::last_os_error()
            );
        }
        if writer {
            let _apt = crate::capture::Apartment::new()?;
            let frame = Frame::new(
                Rect {
                    x: 0,
                    y: 0,
                    right: 2,
                    bottom: 1,
                },
                crate::frame::Color::Sdr(None),
                crate::frame::Alpha::Straight,
                vec![30, 20, 10, 255, 100, 50, 25, 128],
                0,
            )?;
            return crate::output::publish_clipboard_image(&frame);
        }
        run("writer", &name)?;
        ensure!(
            OpenClipboard(null_mut()) != 0,
            "Could not open private clipboard"
        );
        let png = GetClipboardData(RegisterClipboardFormatW(wide("PNG").as_ptr()));
        let dib = GetClipboardData(u32::from(CF_DIBV5));
        ensure!(
            !png.is_null() && !dib.is_null(),
            "Both image formats should survive process exit"
        );
        let ptr = GlobalLock(png);
        ensure!(!ptr.is_null(), "Invalid clipboard PNG");
        let mut reader = png::Decoder::new(std::io::Cursor::new(std::slice::from_raw_parts(
            ptr.cast::<u8>(),
            GlobalSize(png),
        )))
        .read_info()?;
        let mut pixels = [0; 8];
        assert_eq!(reader.output_buffer_size(), Some(pixels.len()));
        reader.next_frame(&mut pixels)?;
        assert_eq!(pixels, [10, 20, 30, 255, 25, 50, 100, 128]);
        GlobalUnlock(png);
        ensure!(
            GlobalSize(dib) >= 124 + 8,
            "DIBV5 header and pixel data missing"
        );
        let header = GlobalLock(dib).cast::<windows_sys::Win32::Graphics::Gdi::BITMAPV5HEADER>();
        ensure!(!header.is_null(), "Invalid DIBV5");
        assert_eq!(
            (
                (*header).bV5Width,
                (*header).bV5Height,
                (*header).bV5BitCount
            ),
            (2, -1, 32)
        );
        assert_eq!((*header).bV5AlphaMask, 0xff000000);
        GlobalUnlock(dib);
        CloseClipboard();
    }
    Ok(())
}
