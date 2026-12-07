// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! DirectWrite label layout shared by the HWND controls and capture surfaces.
use crate::settings::TextSmoothing;
use std::cell::RefCell;
use windows::{
    Win32::{
        Foundation::RECT as WinRect,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{HDC as WinDc, HMONITOR as WinMonitor},
        },
    },
    core::{Interface, PCWSTR, Result, w},
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT, SIZE},
    Graphics::Gdi::*,
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

pub fn layout(
    factory: &IDWriteFactory,
    value: &[u16],
    format: &IDWriteTextFormat,
    width: f32,
    height: f32,
) -> Result<IDWriteTextLayout> {
    unsafe {
        let layout = factory.CreateTextLayout(value, format, width, height)?;
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: value.len() as u32,
        };
        // Segoe UI Variable uses OpenType GPOS, while some fallback faces
        // supply a legacy kern table. DirectWrite exposes separate switches.
        KERNING.with_borrow_mut(|slot| -> Result<()> {
            if slot.is_none() {
                let shaping = factory.CreateTypography()?;
                shaping.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_KERNING,
                    parameter: 1,
                })?;
                *slot = Some(shaping);
            }
            layout.SetTypography(slot.as_ref().unwrap(), range)
        })?;
        layout
            .cast::<IDWriteTextLayout1>()?
            .SetPairKerning(true, range)?;
        Ok(layout)
    }
}

pub fn format(
    factory: &IDWriteFactory,
    face: PCWSTR,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    flags: u32,
    filename: bool,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let format = factory.CreateTextFormat(
            face,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )?;
        format
            .cast::<IDWriteTextFormat3>()?
            .SetAutomaticFontAxes(DWRITE_AUTOMATIC_FONT_AXES_OPTICAL_SIZE)?;
        format.SetWordWrapping(if flags & DT_WORDBREAK != 0 {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        })?;
        if flags & DT_VCENTER != 0 {
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        }
        if flags & DT_CENTER != 0 {
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        } else if flags & DT_RIGHT != 0 {
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
        if flags & DT_END_ELLIPSIS != 0 {
            let ellipsis = factory.CreateEllipsisTrimmingSign(&format)?;
            format.SetTrimming(
                &DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: if filename { u32::from('.') } else { 0 },
                    delimiterCount: u32::from(filename),
                },
                &ellipsis,
            )?;
        }
        Ok(format)
    }
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (rgb & 255) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: ((rgb >> 16) & 255) as f32 / 255.,
        a: 1.,
    }
}

pub struct Surface {
    target: ID2D1DCRenderTarget,
    ink: ID2D1SolidColorBrush,
    pub write: IDWriteFactory,
    dpi: u32,
    monitor: HMONITOR,
    smoothing: TextSmoothing,
}
impl Surface {
    pub fn new(dpi: u32, monitor: HMONITOR, smoothing: TextSmoothing) -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                ..Default::default()
            })?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            if !monitor.is_null() {
                target.SetTextRenderingParams(
                    &write.CreateMonitorRenderingParams(WinMonitor(monitor))?,
                );
            }
            let antialias = match smoothing {
                TextSmoothing::Grayscale => D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                TextSmoothing::System => {
                    let mut enabled = 1i32;
                    let mut kind = 0u32;
                    SystemParametersInfoW(SPI_GETFONTSMOOTHING, 0, (&raw mut enabled).cast(), 0);
                    SystemParametersInfoW(SPI_GETFONTSMOOTHINGTYPE, 0, (&raw mut kind).cast(), 0);
                    if enabled == 0 {
                        D2D1_TEXT_ANTIALIAS_MODE_ALIASED
                    } else if kind == FE_FONTSMOOTHINGSTANDARD {
                        D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
                    } else {
                        D2D1_TEXT_ANTIALIAS_MODE_DEFAULT
                    }
                }
            };
            target.SetTextAntialiasMode(antialias);
            Ok(Self {
                ink: target.CreateSolidColorBrush(&color(0), None)?,
                target,
                write,
                dpi,
                monitor,
                smoothing,
            })
        }
    }
    pub fn paint(
        &self,
        dc: HDC,
        rect: RECT,
        text: &[u16],
        format: &IDWriteTextFormat,
        fg: u32,
        bg: u32,
    ) -> Result<()> {
        let unit = 96. / self.dpi as f32;
        let label = layout(
            &self.write,
            text,
            format,
            (rect.right - rect.left) as f32 * unit,
            (rect.bottom - rect.top) as f32 * unit,
        )?;
        let bounds = WinRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        unsafe {
            self.target.BindDC(WinDc(dc), &bounds)?;
            self.target.BeginDraw();
            self.target.Clear(Some(&color(bg)));
            self.ink.SetColor(&color(fg));
            self.target.DrawTextLayout(
                Default::default(),
                &label,
                &self.ink,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
            self.target.EndDraw(None, None)
        }
    }
}

#[derive(PartialEq, Eq)]
struct FontKey {
    family: [u16; 32],
    height: i32,
    weight: i32,
    dpi: u32,
    flags: u32,
}
thread_local! {
    static CONTROL_SURFACE: RefCell<Option<Surface>> = const { RefCell::new(None) };
    static FORMATS: RefCell<Vec<(FontKey, IDWriteTextFormat)>> = const { RefCell::new(Vec::new()) };
    static KERNING: RefCell<Option<IDWriteTypography>> = const { RefCell::new(None) };
}
// Keep Direct2D off the tray startup path. Drop native text resources when
// the menu, settings form, overlay toolbar or prompt closes on this UI thread.
pub fn release() {
    CONTROL_SURFACE.set(None);
    FORMATS.with_borrow_mut(Vec::clear);
    KERNING.set(None);
}

fn selected_format(
    factory: &IDWriteFactory,
    dc: HDC,
    dpi: u32,
    flags: u32,
) -> Result<IDWriteTextFormat> {
    let mut font = LOGFONTW::default();
    unsafe {
        GetObjectW(
            GetCurrentObject(dc, OBJ_FONT as _),
            size_of::<LOGFONTW>() as _,
            (&raw mut font).cast(),
        );
    }
    let key = FontKey {
        family: font.lfFaceName,
        weight: font.lfWeight,
        height: font.lfHeight,
        dpi,
        flags,
    };
    FORMATS.with_borrow_mut(|formats| {
        if let Some((_, f)) = formats.iter().find(|(k, _)| *k == key) {
            return Ok(f.clone());
        }
        let f = format(
            factory,
            PCWSTR(font.lfFaceName.as_ptr()),
            font.lfHeight.unsigned_abs().max(1) as f32 * 96. / dpi as f32,
            DWRITE_FONT_WEIGHT(font.lfWeight),
            flags,
            false,
        )?;
        if formats.len() == 32 {
            formats.clear();
        }
        formats.push((key, f.clone()));
        Ok(f)
    })
}
pub fn measure(h: HWND, dc: HDC, text: &[u16], width: i32, flags: u32) -> SIZE {
    if text.is_empty() {
        return SIZE::default();
    }
    let dpi = unsafe { GetDpiForWindow(h) }.max(96);
    let scale = dpi as f32 / 96.;
    let metrics = (|| -> Result<_> {
        let write = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }?;
        let fmt = selected_format(&write, dc, dpi, flags & !DT_END_ELLIPSIS)?;
        let layout = layout(&write, text, &fmt, width.max(1) as f32 / scale, 1_000_000.)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut m)?;
        }
        Ok(SIZE {
            cx: (m.widthIncludingTrailingWhitespace * scale).ceil() as _,
            cy: (m.height * scale).ceil() as _,
        })
    })();
    metrics.unwrap_or_else(|_| {
        let mut rect = RECT {
            right: width,
            ..Default::default()
        };
        unsafe {
            DrawTextW(
                dc,
                text.as_ptr(),
                text.len() as _,
                &mut rect,
                flags | DT_NOPREFIX | DT_CALCRECT,
            );
        }
        SIZE {
            cx: rect.right,
            cy: rect.bottom,
        }
    })
}
pub fn draw(h: HWND, dc: HDC, text: &[u16], mut rect: RECT, flags: u32, smoothing: TextSmoothing) {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(h) }.max(96);
    let monitor = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
    let result = CONTROL_SURFACE.with_borrow_mut(|cache| -> Result<()> {
        if cache
            .as_ref()
            .is_none_or(|s| (s.dpi, s.monitor, s.smoothing) != (dpi, monitor, smoothing))
        {
            *cache = Some(Surface::new(dpi, monitor, smoothing)?);
        }
        let surface = cache.as_ref().unwrap();
        let fmt = selected_format(&surface.write, dc, dpi, flags)?;
        surface.paint(dc, rect, text, &fmt, unsafe { GetTextColor(dc) }, unsafe {
            GetBkColor(dc)
        })
    });
    if result.is_err() {
        release();
        unsafe {
            DrawTextW(
                dc,
                text.as_ptr(),
                text.len() as _,
                &mut rect,
                flags | DT_NOPREFIX,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_use_the_fonts_pair_adjustments_and_natural_advances() -> Result<()> {
        let write = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let text_format = format(
            &write,
            w!("Segoe UI Variable Text"),
            15.,
            DWRITE_FONT_WEIGHT_NORMAL,
            DT_SINGLELINE,
            false,
        )?;
        for sample in ["AVATAR To Wa", "To", "Capture & overlay"] {
            let label: Vec<_> = sample.encode_utf16().collect();
            let shaped = layout(&write, &label, &text_format, 500., 40.)?;
            let mut kerned = DWRITE_TEXT_METRICS::default();
            let mut unkerned = DWRITE_TEXT_METRICS::default();
            unsafe {
                shaped.GetMetrics(&mut kerned)?;
                let run = shaped.cast::<IDWriteTextLayout1>()?;
                let mut enabled = Default::default();
                run.GetPairKerning(0, &mut enabled, None)?;
                assert!(enabled.as_bool());
                let range = DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: label.len() as _,
                };
                run.SetPairKerning(false, range)?;
                let off = write.CreateTypography()?;
                off.AddFontFeature(DWRITE_FONT_FEATURE {
                    nameTag: DWRITE_FONT_FEATURE_TAG_KERNING,
                    parameter: 0,
                })?;
                shaped.SetTypography(&off, range)?;
                shaped.GetMetrics(&mut unkerned)?;
            }
            println!(
                "{sample}: pair kerning {:.3} DIP, unkerned {:.3} DIP",
                kerned.width, unkerned.width
            );
            if sample != "Capture & overlay" {
                assert!(kerned.width + 0.5 < unkerned.width);
            }
            assert_ne!(kerned.width.fract(), 0.);
        }
        Ok(())
    }
}
