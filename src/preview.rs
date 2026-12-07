// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A temporary screenshot notification. The helper owns its window and pixels
//! so neither a one-shot capture nor the resident worker waits for dismissal.
mod text;
use crate::{
    Settings, codec,
    frame::{Frame, Rect},
    i18n::{self, tr},
    output, preferences,
    settings::{AlphaMode, wide},
    theme::{self, Palette},
    winui,
};
use anyhow::{Context, Result, ensure};
use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use text::Typography;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    UI::{
        Controls::*, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::VK_ESCAPE,
        WindowsAndMessaging::*,
    },
};

const CLASS: &str = "Zeuxis.SavedPreview";
const OPEN: usize = 1;
const FOLDER: usize = 2;
const DISMISS: usize = 3;
const CHOICE: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
const LIFETIME: Duration = Duration::from_secs(6);
const MAX_WIDTH: i32 = 640;
const MAX_HEIGHT: i32 = 360;

fn fit(width: usize, height: usize, max_width: i32, max_height: i32) -> (i32, i32) {
    let scale = (f64::from(max_width) / width as f64).min(f64::from(max_height) / height as f64);
    (
        (width as f64 * scale).round().max(1.) as i32,
        (height as f64 * scale).round().max(1.) as i32,
    )
}

// WIC accepts a UINT-sized source buffer. For captures beyond that limit,
// sample a 4× grid in the original representation before area filtering it.
fn sampled_source(frame: &Frame, width: usize, height: usize) -> Result<Frame> {
    let (w, h) = (frame.bounds.width(), frame.bounds.height());
    let (width, height) = (width.min(w), height.min(h));
    let bpp = frame.color.stride();
    let mut pixels = Vec::with_capacity(width * height * bpp);
    for y in 0..height {
        let row = (2 * y + 1) * h / (2 * height) * w;
        for x in 0..width {
            let left = (row + (2 * x + 1) * w / (2 * width)) * bpp;
            pixels.extend_from_slice(&frame.pixels[left..left + bpp]);
        }
    }
    Frame::new(
        Rect {
            x: 0,
            y: 0,
            right: width as _,
            bottom: height as _,
        },
        frame.color.clone(),
        frame.alpha,
        pixels,
        frame.time_100ns,
    )
}

fn thumbnail(frame: &Frame, alpha: AlphaMode) -> Result<Frame> {
    use crate::frame::{Alpha, Color};
    use windows::Win32::{Graphics::Imaging::*, System::Com::*};
    use windows::core::Interface;

    let (w, h) = (frame.bounds.width(), frame.bounds.height());
    let (tw, th) = fit(
        w,
        h,
        w.min(MAX_WIDTH as usize) as i32,
        h.min(MAX_HEIGHT as usize) as i32,
    );
    if (w, h) == (tw as usize, th as usize) {
        let mut image = codec::preview_srgb(frame, alpha)?;
        image.bounds = Rect {
            x: 0,
            y: 0,
            right: tw,
            bottom: th,
        };
        return Ok(image);
    }
    let sampled;
    let frame = if frame.pixels.len() > u32::MAX as usize {
        sampled = sampled_source(frame, tw as usize * 4, th as usize * 4)?;
        &sampled
    } else {
        frame
    };
    let (w, h) = (frame.bounds.width(), frame.bounds.height());
    let associated = frame.alpha == Alpha::Associated;
    let format = match (&frame.color, associated) {
        (Color::ScRgb, true) => GUID_WICPixelFormat64bppPRGBAHalf,
        (Color::ScRgb, false) => GUID_WICPixelFormat64bppRGBAHalf,
        (_, true) => GUID_WICPixelFormat32bppPBGRA,
        (_, false) => GUID_WICPixelFormat32bppBGRA,
    };
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)?;
        let bitmap = factory.CreateBitmapFromMemory(
            w as _,
            h as _,
            &format,
            (w * frame.color.stride()) as _,
            &frame.pixels,
        )?;
        let mut source: IWICBitmapSource = bitmap.cast()?;
        if !frame.color.profile().is_empty() {
            let from = factory.CreateColorContext()?;
            from.InitializeFromMemory(frame.color.profile())?;
            let to = factory.CreateColorContext()?;
            to.InitializeFromExifColorSpace(1)?;
            let transform = factory.CreateColorTransformer()?;
            let straight = WICConvertBitmapSource(&GUID_WICPixelFormat64bppRGBA, &source)?;
            transform.Initialize(&straight, &from, &to, &GUID_WICPixelFormat64bppRGBA)?;
            source = transform.cast()?;
        }
        // Integrate pixel coverage in premultiplied linear light before tone
        // mapping. Thin lines remain visible and hidden RGB cannot bleed out.
        let linear = WICConvertBitmapSource(&GUID_WICPixelFormat128bppPRGBAFloat, &source)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&linear, tw as _, th as _, WICBitmapInterpolationModeFant)?;
        let (encoded, color, association) = match frame.color {
            Color::ScRgb => (
                GUID_WICPixelFormat64bppPRGBAHalf,
                Color::ScRgb,
                Alpha::Associated,
            ),
            Color::Sdr(_) => (
                GUID_WICPixelFormat32bppBGRA,
                Color::Sdr(None),
                Alpha::Straight,
            ),
        };
        let output = WICConvertBitmapSource(&encoded, &scaler)?;
        let stride = tw as usize * color.stride();
        let mut pixels = vec![0; stride * th as usize];
        output.CopyPixels(null(), stride as _, &mut pixels)?;
        let averaged = Frame::new(
            Rect {
                x: 0,
                y: 0,
                right: tw,
                bottom: th,
            },
            color,
            association,
            pixels,
            frame.time_100ns,
        )?;
        codec::preview_srgb(&averaged, alpha)
    }
}

pub fn show(path: &Path, frame: &Frame, alpha: AlphaMode, count: usize) -> Result<()> {
    let image = thumbnail(frame, alpha)?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("saved-preview")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Rust gives new Windows processes inheritable handles. The thumbnail
    // helper must not keep the one-shot caller's redirected output, or the
    // resident's worker command pipes, alive until its own window closes.
    let mut restore = Vec::new();
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let mut flags = 0;
        let stream = unsafe { GetStdHandle(id) };
        if unsafe { GetHandleInformation(stream, &mut flags) } != 0
            && flags & HANDLE_FLAG_INHERIT != 0
            && unsafe { SetHandleInformation(stream, HANDLE_FLAG_INHERIT, 0) } != 0
        {
            restore.push(stream);
        }
    }
    let child = command.spawn();
    for stream in restore {
        unsafe { SetHandleInformation(stream, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
    }
    let mut child = child?;
    let mut input = child.stdin.take().context("Missing preview input")?;
    for n in [
        frame.bounds.x,
        frame.bounds.y,
        frame.bounds.right,
        frame.bounds.bottom,
        image.bounds.right,
        image.bounds.bottom,
        i32::try_from(count)?,
    ] {
        input.write_all(&n.to_le_bytes())?;
    }
    input.write_all(&image.pixels)?;
    Ok(())
}

struct Image {
    source: Rect,
    width: i32,
    height: i32,
    count: i32,
    pixels: Vec<u8>,
}
impl Image {
    fn read(mut input: impl Read) -> Result<Self> {
        let mut header = [0u8; 7 * 4];
        input.read_exact(&mut header)?;
        let [x, y, right, bottom, width, height, count] =
            std::array::from_fn(|i| i32::from_le_bytes(header.as_chunks::<4>().0[i]));
        ensure!(
            x < right
                && y < bottom
                && count > 0
                && (1..=MAX_WIDTH).contains(&width)
                && (1..=MAX_HEIGHT).contains(&height),
            "Invalid preview dimensions"
        );
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        input.read_exact(&mut pixels)?;
        // GDI's BI_RGB ignores alpha. Put transparent pixels over a neutral
        // checker here; they stay untouched in both the file and clipboard.
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let tile = ((i % width as usize) / 12 + (i / width as usize) / 12) % 2;
            let bg = if tile == 0 { 175 } else { 212 };
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + bg * (255 - a) + 127) / 255) as u8;
            }
            p[3] = 255;
        }
        Ok(Self {
            source: Rect {
                x,
                y,
                right,
                bottom,
            },
            width,
            height,
            count,
            pixels,
        })
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
fn fill(dc: HDC, bounds: &RECT, color: u32) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, bounds, GetStockObject(DC_BRUSH) as _);
    }
}

struct Card<'a> {
    image: &'a Image,
    name: String,
    details: String,
    title: String,
    pal: Palette,
    typography: Typography,
    dpi: i32,
    width: i32,
    picture: RECT,
    height: i32,
}
impl Card<'_> {
    fn px(&self, n: i32) -> i32 {
        n * self.dpi / 96
    }
    fn paint(&self, dc: HDC) {
        let p = |n| self.px(n);
        fill(
            dc,
            &rect(0, 0, self.width, self.height),
            self.pal.background,
        );
        fill(dc, &rect(0, 0, self.width, p(2)), self.pal.accent);
        let inner = self.width - p(24);
        unsafe {
            DrawIconEx(
                dc,
                p(12),
                p(11),
                winui::small_icon(),
                p(16),
                p(16),
                0,
                null_mut(),
                DI_NORMAL,
            );
        }
        self.typography.draw(
            dc,
            rect(p(36), p(5), self.width - p(80), p(28)),
            &self.title,
            &self.typography.title,
            self.pal.text,
            self.pal.background,
        );
        let r = self.picture;
        fill(dc, &r, self.pal.surface);
        let (w, h) = fit(
            self.image.width as _,
            self.image.height as _,
            r.right - r.left,
            r.bottom - r.top,
        );
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: self.image.width,
                biHeight: -self.image.height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, null_mut());
            StretchDIBits(
                dc,
                r.left + (r.right - r.left - w) / 2,
                r.top + (r.bottom - r.top - h) / 2,
                w,
                h,
                0,
                0,
                self.image.width,
                self.image.height,
                self.image.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        self.typography.draw(
            dc,
            rect(p(12), r.bottom + p(5), inner, p(22)),
            &self.name,
            &self.typography.filename,
            self.pal.text,
            self.pal.background,
        );
        self.typography.draw(
            dc,
            rect(p(12), r.bottom + p(27), inner, p(18)),
            &self.details,
            &self.typography.detail,
            self.pal.muted,
            self.pal.background,
        );
    }
    fn button(&self, item: &DRAWITEMSTRUCT) {
        let close = item.CtlID == DISMISS as u32;
        let (txt, color) = if close {
            ("×".to_string(), self.pal.muted)
        } else {
            (winui::text(item.hwndItem), self.pal.text)
        };
        let bg = if close && item.itemState & ODS_SELECTED == 0 {
            self.pal.background
        } else {
            self.pal.surface
        };
        fill(item.hDC, &item.rcItem, bg);
        self.typography.draw(
            item.hDC,
            item.rcItem,
            &txt,
            &self.typography.action,
            color,
            bg,
        );
        if item.itemState & (ODS_FOCUS | ODS_SELECTED) != 0 {
            unsafe {
                DrawFocusRect(item.hDC, &item.rcItem);
            }
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe {
        let card = (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Card<'_>).as_ref();
        match m {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                if let Some(c) = card {
                    c.paint(dc);
                }
                EndPaint(h, &ps);
                0
            }
            WM_DRAWITEM if l != 0 => {
                if let Some(c) = card {
                    c.button(&*(l as *const DRAWITEMSTRUCT));
                }
                1
            }
            WM_COMMAND => {
                PostMessageW(h, CHOICE, w & 0xffff, 0);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, CHOICE, DISMISS, 0);
                0
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_DISPLAYCHANGE
            | WM_DPICHANGED => {
                if card.is_some() {
                    PostMessageW(h, REFRESH, 0, 0);
                }
                0
            }
            m if card.is_some() && m == preferences::appearance_message() => {
                PostMessageW(h, REFRESH, 0, 0);
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

pub fn run(path: &Path) -> Result<()> {
    let image = Image::read(std::io::stdin().lock())?;
    winui::class(CLASS, Some(proc), null_mut())?;
    let mut deadline = Instant::now() + LIFETIME;
    while display(path, &image, &mut deadline)? {}
    Ok(())
}

// Rebuild only when Windows or Apply changes appearance/DPI during the
// preview. The native buttons retain accessible names and keyboard support.
fn display(path: &Path, image: &Image, deadline: &mut Instant) -> Result<bool> {
    unsafe {
        let anchor = RECT {
            left: image.source.x,
            top: image.source.y,
            right: image.source.right,
            bottom: image.source.bottom,
        };
        let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        ensure!(
            GetMonitorInfoW(monitor, &mut info) != 0,
            "Cannot locate the preview monitor"
        );
        let work = info.rcWork;
        let settings = Settings::load()?;
        if !settings.show_save_preview {
            return Ok(false);
        }
        i18n::set_language(settings.language);
        let pal = theme::palette(&settings);
        let title = if image.count == 1 {
            tr("Capture saved")
        } else {
            i18n::saved_count(image.count as _)
        };
        // Declare the card before the HWND; its address is valid through
        // DestroyWindow and every synchronous child paint during teardown.
        let card;
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let accessible_title = format!("{title} — {name}");
        let window = winui::window(
            CLASS,
            &accessible_title,
            WS_POPUP | WS_CLIPCHILDREN,
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            [work.left, work.top, 1, 1],
            null_mut(),
        )?;
        let h = window.0;
        ensure!(
            SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) != 0,
            "Cannot exclude the preview from screen capture"
        );
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let px = |v| v * dpi / 96;
        let width = px(340).min(work.right - work.left - px(16));
        let inner = width - px(24);
        let available = work.bottom - work.top - px(166);
        ensure!(
            inner > 0 && available > 0,
            "Insufficient space for the save preview"
        );
        let picture_h = (inner * image.height / image.width)
            .clamp(px(80), px(155))
            .min(available);
        let picture = rect(px(12), px(36), inner, picture_h);
        let height = picture.bottom + px(91);
        let format = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_uppercase();
        card = Card {
            image,
            name,
            details: format!(
                "{} × {}  ·  {format}",
                image.source.width(),
                image.source.height()
            ),
            title,
            pal,
            typography: Typography::new(dpi as _, monitor, pal)?,
            dpi,
            width,
            picture,
            height,
        };
        SetWindowLongPtrW(h, GWLP_USERDATA, &raw const card as isize);
        let gap = px(5);
        let half = (inner - gap) / 2;
        let row = picture.bottom + px(50);
        for (id, name, dims) in [
            (OPEN, "Open file", [px(12), row, half, px(30)]),
            (
                FOLDER,
                "Open folder",
                [px(12) + half + gap, row, inner - half - gap, px(30)],
            ),
            (
                DISMISS,
                "Dismiss preview",
                [width - px(36), px(4), px(30), px(30)],
            ),
        ] {
            winui::child(
                h,
                "BUTTON",
                &tr(name),
                WS_TABSTOP | BS_OWNERDRAW as u32,
                id,
                dims,
            )?;
        }
        // A burst of saves replaces the previous preview on this monitor.
        let class = wide(CLASS);
        let mut other = null_mut();
        loop {
            other = FindWindowExW(null_mut(), other, class.as_ptr(), null());
            if other.is_null() {
                break;
            }
            if other != h
                && IsWindowVisible(other) != 0
                && MonitorFromWindow(other, MONITOR_DEFAULTTONEAREST) == monitor
            {
                PostMessageW(other, CHOICE, DISMISS, 0);
            }
        }
        ensure!(
            SetTimer(h, 1, 250, None) != 0,
            "Cannot schedule preview dismissal"
        );
        SetWindowPos(
            h,
            HWND_TOPMOST,
            work.right - width - px(8),
            work.bottom - height - px(8),
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let mut msg = MSG::default();
        loop {
            if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
                return Ok(false);
            }
            if msg.hwnd == h {
                match msg.message {
                    CHOICE => {
                        ShowWindow(h, SW_HIDE);
                        let target = match msg.wParam {
                            OPEN => Some(path),
                            FOLDER => path.parent(),
                            _ => None,
                        };
                        if let Some(target) = target
                            && let Err(error) = output::launch(target)
                        {
                            winui::error(&crate::localized_error(&error));
                        }
                        return Ok(false);
                    }
                    REFRESH => return Ok(true),
                    WM_TIMER => {
                        let mut p = POINT::default();
                        let mut r = RECT::default();
                        GetWindowRect(h, &mut r);
                        if GetForegroundWindow() == h
                            || (GetCursorPos(&mut p) != 0 && PtInRect(&r, p) != 0)
                        {
                            *deadline = Instant::now() + LIFETIME;
                        } else if Instant::now() >= *deadline {
                            return Ok(false);
                        }
                        continue;
                    }
                    _ => (),
                }
            }
            if msg.message == WM_KEYDOWN && msg.wParam == usize::from(VK_ESCAPE) {
                return Ok(false);
            }
            if IsDialogMessageW(h, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Alpha, Color};

    #[test]
    fn miniature_is_bounded_and_retains_source_alpha_and_matte() -> Result<()> {
        let _apartment = crate::capture::Apartment::new()?;
        let bounds = Rect {
            x: -3000,
            y: -2,
            right: 0,
            bottom: 0,
        };
        let pixels = [2, 90, 237, 0].repeat(bounds.width() * bounds.height());
        let capture = Frame::new(bounds, Color::Sdr(None), Alpha::Straight, pixels, 0)?;
        let clear = thumbnail(&capture, AlphaMode::Source)?;
        assert_eq!((clear.bounds.width(), clear.bounds.height()), (640, 1));
        assert!(clear.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 0));
        let matte = thumbnail(&capture, AlphaMode::White)?;
        assert!(
            matte
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [255; 4])
        );
        assert!(
            capture
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [2, 90, 237, 0])
        );
        Ok(())
    }
    #[test]
    fn thumbnail_filters_letter_strokes_and_transparent_edges() -> Result<()> {
        let _apartment = crate::capture::Apartment::new()?;
        let bounds = Rect {
            x: -20,
            y: 5,
            right: 1260,
            bottom: 6,
        };
        for (pair, expected) in [
            ([0, 0, 0, 255, 255, 255, 255, 255], [188, 188, 188, 255]),
            ([0, 0, 255, 255, 0, 255, 0, 0], [0, 0, 255, 128]),
        ] {
            let src = Frame::new(
                bounds,
                Color::Sdr(None),
                Alpha::Straight,
                pair.repeat(640),
                0,
            )?;
            let thumb = thumbnail(&src, AlphaMode::Source)?;
            assert!(
                thumb.pixels.as_chunks::<4>().0.iter().all(|rgba| rgba
                    .iter()
                    .zip(expected)
                    .all(|(v, want)| v.abs_diff(want) <= 1)),
                "expected {expected:?}, got {:?}",
                &thumb.pixels[..4]
            );
        }
        Ok(())
    }
    #[test]
    fn solid_sdr_levels_match_at_native_and_reduced_sizes() -> Result<()> {
        let _apartment = crate::capture::Apartment::new()?;
        for shade in [0, 128, 255] {
            let pixel = [shade, shade, shade, 255];
            for right in [32, 1280] {
                let src = Frame::new(
                    Rect {
                        x: 0,
                        y: 0,
                        right,
                        bottom: 2,
                    },
                    Color::Sdr(None),
                    Alpha::Opaque,
                    pixel.repeat(right as usize * 2),
                    0,
                )?;
                let thumb = thumbnail(&src, AlphaMode::Source)?;
                assert!(
                    thumb.pixels.as_chunks::<4>().0.iter().all(|v| *v == pixel),
                    "input {shade}, width {right}, got {:?}",
                    &thumb.pixels[..4]
                );
            }
        }
        Ok(())
    }
    #[test]
    fn hdr_reduction_retains_extended_light_and_ignores_hidden_color() -> Result<()> {
        use exr::prelude::f16;
        let _apartment = crate::capture::Apartment::new()?;
        let half = |v: [f32; 4]| v.map(|n| f16::from_f32(n).to_le_bytes()).concat();
        let pair = [half([4., 0.5, 0., 0.5]), half([0., 4., 0., 0.])].concat();
        let bounds = Rect {
            x: 0,
            y: 0,
            right: 1280,
            bottom: 1,
        };
        let src = Frame::new(bounds, Color::ScRgb, Alpha::Straight, pair.repeat(640), 0)?;
        let reference = Frame::new(
            Rect { right: 1, ..bounds },
            Color::ScRgb,
            Alpha::Straight,
            half([4., 0.5, 0., 0.25]),
            0,
        )?;
        let expected = codec::preview_srgb(&reference, AlphaMode::Source)?;
        let thumb = thumbnail(&src, AlphaMode::Source)?;
        assert!(
            thumb
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p == &expected.pixels[..]),
            "expected {:?}, got {:?}",
            expected.pixels,
            &thumb.pixels[..4]
        );
        Ok(())
    }
    #[test]
    fn oversized_source_sampling_covers_the_original_without_expanding_thin_images() -> Result<()> {
        let pixels = (0..16).flat_map(|x| [x, 0, 0, 255]).collect();
        let capture = Frame::new(
            Rect {
                x: -16,
                y: -1,
                right: 0,
                bottom: 0,
            },
            Color::Sdr(None),
            Alpha::Opaque,
            pixels,
            17,
        )?;
        let sampled = sampled_source(&capture, 4, 4)?;
        assert_eq!((sampled.bounds.width(), sampled.bounds.height()), (4, 1));
        assert_eq!(sampled.time_100ns, 17);
        assert_eq!(sampled.alpha, Alpha::Opaque);
        assert_eq!(
            sampled
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[0])
                .collect::<Vec<_>>(),
            [2, 6, 10, 14]
        );
        Ok(())
    }
    fn packet(header: [i32; 7], pixels: &[u8]) -> Vec<u8> {
        let mut bytes = header
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>();
        bytes.extend_from_slice(pixels);
        bytes
    }
    #[test]
    fn preview_pipe_rejects_invalid_sizes_and_composites_transparency() -> Result<()> {
        let bytes = packet([-2, 0, 0, 1, 2, 1, 3], &[0, 1, 2, 0, 40, 70, 90, 255]);
        let img = Image::read(bytes.as_slice())?;
        assert_eq!(img.pixels, [175, 175, 175, 255, 40, 70, 90, 255]);
        assert_eq!(img.count, 3);
        assert!(Image::read(&bytes[..bytes.len() - 1]).is_err());
        assert!(Image::read(packet([0, 0, 1, 1, i32::MAX, i32::MAX, 1], &[]).as_slice()).is_err());
        Ok(())
    }
    #[test]
    fn native_card_renders_smoothed_type_and_a_letterboxed_thumbnail_at_each_dpi() -> Result<()> {
        let image = Image::read(packet([0, 0, 1, 1, 1, 1, 1], &[30, 80, 200, 255]).as_slice())?;
        for (dpi, background, text) in [(96, 250, 30), (120, 30, 248), (144, 250, 30)] {
            let px = |v| v * dpi / 96;
            let pal = Palette {
                background: theme::rgb(background, background, background),
                text: theme::rgb(text, text, text),
                ..Palette::LIGHT
            };
            let card = Card {
                image: &image,
                name: "image.png".into(),
                details: "1 × 1  ·  PNG".into(),
                title: "Capture saved".into(),
                pal,
                typography: Typography::new(dpi as _, null_mut(), pal)?,
                dpi,
                width: px(340),
                picture: rect(px(12), px(36), px(316), px(100)),
                height: px(227),
            };
            unsafe {
                let dc = CreateCompatibleDC(null_mut());
                ensure!(!dc.is_null(), "memory DC");
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as _,
                        biWidth: card.width,
                        biHeight: -card.height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = null_mut();
                let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                ensure!(!bitmap.is_null(), "memory bitmap");
                let old = SelectObject(dc, bitmap as _);
                card.paint(dc);
                GdiFlush();
                let pixels = std::slice::from_raw_parts(
                    bits.cast::<[u8; 4]>(),
                    (card.width * card.height) as usize,
                );
                let mut tones = std::collections::BTreeSet::new();
                for y in px(5)..px(33) {
                    for x in px(36)..px(270) {
                        let [b, g, r, _] = pixels[(y * card.width + x) as usize];
                        if r != background {
                            assert!(
                                r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1,
                                "colored fringe in grayscale mode"
                            );
                            tones.insert(r);
                        }
                    }
                }
                let center = GetPixel(dc, px(170), px(86));
                let letterbox = GetPixel(dc, px(30), px(86));
                SelectObject(dc, old);
                DeleteObject(bitmap as _);
                DeleteDC(dc);
                assert_eq!(center, theme::rgb(200, 80, 30));
                assert_eq!(letterbox, pal.surface);
                assert!(
                    tones.len() >= 8,
                    "only {} distinct text coverage levels at {dpi} DPI",
                    tones.len()
                );
            }
        }
        Ok(())
    }
}
