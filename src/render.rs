// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    frame::{Color, Frame, Rect},
    settings::{OverlayOptions, TextSmoothing},
    theme::Palette,
};
use anyhow::Result;
use std::cell::OnceCell;
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, IDXGIDevice},
        },
    },
    core::{Interface, w},
};

pub struct Graphics {
    d2d: ID2D1Device,
    compositor: IDCompositionDesktopDevice,
}
impl Graphics {
    pub fn new() -> Result<Self> {
        unsafe {
            let device = crate::capture::device()?;
            let dxgi = device.cast::<IDXGIDevice>()?;
            let d2d = D2D1CreateDevice(&dxgi, None)?;
            let compositor = DCompositionCreateDevice2(&d2d)?;
            Ok(Self { d2d, compositor })
        }
    }
    pub fn commit(&self) -> Result<()> {
        unsafe { self.compositor.Commit()? };
        Ok(())
    }
    pub fn wait_for_first_frame(&self) -> Result<()> {
        unsafe { self.compositor.WaitForCommitCompletion()? };
        Ok(())
    }
    pub fn surface(&self, hwnd: isize, f: &Frame) -> Result<Surface> {
        unsafe {
            let hdr = f.color == Color::ScRgb;
            let format = if hdr {
                DXGI_FORMAT_R16G16B16A16_FLOAT
            } else {
                DXGI_FORMAT_B8G8R8A8_UNORM
            };
            let size = D2D_SIZE_U {
                width: f.bounds.width() as u32,
                height: f.bounds.height() as u32,
            };
            // Leave the scanout cadence to DWM when a selected monitor is static.
            // FP16 composition content is linear scRGB and BGRA8 is SDR.
            let target = self.compositor.CreateTargetForHwnd(HWND(hwnd as _), true)?;
            let canvas = self.compositor.CreateSurface(
                size.width,
                size.height,
                format,
                DXGI_ALPHA_MODE_IGNORE,
            )?;
            let visual = self.compositor.CreateVisual()?;
            visual.SetContent(&canvas)?;
            target.SetRoot(&visual)?;
            let ctx = self
                .d2d
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let pixel = D2D1_PIXEL_FORMAT {
                format,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            };
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: pixel,
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let frozen = ctx.CreateBitmap(
                size,
                Some(f.pixels.as_ptr().cast()),
                (f.bounds.width() * f.color.stride()) as _,
                &props,
            )?;
            let shade = ctx.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.,
                    g: 0.,
                    b: 0.,
                    a: 0.44,
                },
                None,
            )?;
            let line = ctx.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.12,
                    g: 0.76,
                    b: 1.0,
                    a: 1.0,
                },
                None,
            )?;
            Ok(Surface {
                _target: target,
                canvas,
                frozen,
                shade,
                line,
                bounds: f.bounds,
                scale: windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd as _).max(96) as f32
                    / 96.0,
                text: OnceCell::new(),
            })
        }
    }
}
pub struct Surface {
    _target: IDCompositionTarget,
    canvas: IDCompositionSurface,
    frozen: ID2D1Bitmap1,
    shade: ID2D1SolidColorBrush,
    line: ID2D1SolidColorBrush,
    bounds: Rect,
    scale: f32,
    text: OnceCell<(IDWriteFactory, IDWriteTextFormat)>,
}

fn color(value: u32, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (value & 255) as f32 / 255.,
        g: ((value >> 8) & 255) as f32 / 255.,
        b: ((value >> 16) & 255) as f32 / 255.,
        a: alpha,
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// Center on the hovered physical pixel. Only the panel moves when it reaches
/// an edge, so a pixel at a monitor seam is still the center cell.
struct Loupe {
    sample: Rect,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    size: i32,
    cell: i32,
}
impl Loupe {
    fn layout(bounds: Rect, cursor: (i32, i32), zoom: u8, scale: f32, lines: i32) -> Self {
        let cell = i32::from(zoom.max(2));
        let margin = (18. * scale).round() as i32;
        let cells = ((132. * scale) as i32 / cell).max(3) | 1;
        let radius = cells / 2;
        let size = cells * cell;
        let width = size.max(if lines > 0 {
            (142. * scale) as i32
        } else {
            size
        });
        let height = size + lines * (20. * scale).ceil() as i32;
        let place = |p: i32, min: i32, max: i32, length: i32| {
            let preferred = if p + margin + length <= max {
                p + margin
            } else {
                p - margin - length
            };
            preferred.clamp(min + 1, (max - length - 1).max(min + 1))
        };
        Self {
            sample: Rect {
                x: cursor.0 - radius,
                y: cursor.1 - radius,
                right: cursor.0 + radius + 1,
                bottom: cursor.1 + radius + 1,
            },
            left: place(cursor.0, bounds.x, bounds.right, width) - bounds.x,
            top: place(cursor.1, bounds.y, bounds.bottom, height) - bounds.y,
            size,
            width,
            height,
            cell,
        }
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Scene {
    pub selection: Option<Rect>,
    pub cursor: Option<(i32, i32)>,
}

fn damage(
    bounds: Rect,
    scale: f32,
    old: Scene,
    new: Scene,
    options: &OverlayOptions,
) -> Option<Rect> {
    let selection = |s: Scene| s.selection.and_then(|r| r.intersection(bounds));
    let old_selection = selection(old);
    let new_selection = selection(new);
    let mut changed = None;
    let mut include = |r: Rect| {
        changed = Some(changed.map_or(r, |prev: Rect| prev.union(r)));
    };
    if old_selection != new_selection {
        for r in [old_selection, new_selection].into_iter().flatten() {
            include(r);
        }
    }
    let cursor = |s: Scene| s.cursor.filter(|&(x, y)| bounds.contains(x, y));
    if cursor(old) != cursor(new) || (options.coordinates && old.selection != new.selection) {
        for scene in [old, new] {
            if let Some(p) = cursor(scene) {
                let lines = if options.coordinates {
                    1 + i32::from(scene.selection.is_some())
                } else {
                    0
                };
                let panel = Loupe::layout(bounds, p, options.zoom, scale, lines);
                let x = bounds.x + panel.left;
                let y = bounds.y + panel.top;
                include(Rect {
                    x,
                    y,
                    right: x + panel.width,
                    bottom: y + panel.height,
                });
            }
        }
    }
    // Include the outside half of selection and loupe outline strokes.
    changed.and_then(|r| {
        Rect {
            x: r.x.saturating_sub(2),
            y: r.y.saturating_sub(2),
            right: r.right.saturating_add(2),
            bottom: r.bottom.saturating_add(2),
        }
        .intersection(bounds)
    })
}

impl Surface {
    /// A static monitor selection has no rendering dependency on the pointer.
    pub fn damage(&self, old: Scene, new: Scene, options: &OverlayOptions) -> Option<Rect> {
        damage(self.bounds, self.scale, old, new, options)
    }

    pub fn draw<'a>(
        &self,
        dirty: Rect,
        scene: Scene,
        options: &OverlayOptions,
        palette: Palette,
        neighbors: impl Iterator<Item = &'a Surface>,
    ) -> Result<()> {
        unsafe {
            let bounds = self.bounds;
            let local = |r: Rect| D2D_RECT_F {
                left: (r.x - bounds.x) as f32,
                top: (r.y - bounds.y) as f32,
                right: (r.right - bounds.x) as f32,
                bottom: (r.bottom - bounds.y) as f32,
            };
            let update = RECT {
                left: dirty.x - bounds.x,
                top: dirty.y - bounds.y,
                right: dirty.right - bounds.x,
                bottom: dirty.bottom - bounds.y,
            };
            let mut offset = POINT::default();
            let ctx: ID2D1DeviceContext = self.canvas.BeginDraw(Some(&update), &mut offset)?;
            ctx.SetDpi(96., 96.);
            ctx.SetTransform(&windows_numerics::Matrix3x2::translation(
                (offset.x - update.left) as f32,
                (offset.y - update.top) as f32,
            ));
            ctx.SetTextAntialiasMode(match palette.text_smoothing {
                TextSmoothing::Grayscale => D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                TextSmoothing::System => D2D1_TEXT_ANTIALIAS_MODE_DEFAULT,
            });
            ctx.PushAxisAlignedClip(&local(dirty), D2D1_ANTIALIAS_MODE_ALIASED);
            let selected = scene.selection.and_then(|s| bounds.intersection(s));
            let draw_frozen = |r: Rect| {
                let r = local(r);
                ctx.DrawBitmap(
                    &self.frozen,
                    Some(&r),
                    1.,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    Some(&r),
                    None,
                );
            };
            draw_frozen(dirty);
            if selected != Some(bounds) {
                ctx.FillRectangle(&local(dirty), &self.shade);
                if let Some(r) = selected.and_then(|r| r.intersection(dirty)) {
                    draw_frozen(r);
                }
            }
            if let Some(r) = selected {
                let r = local(r);
                let edge = D2D_RECT_F {
                    left: r.left + 1.,
                    top: r.top + 1.,
                    right: r.right - 1.,
                    bottom: r.bottom - 1.,
                };
                self.line.SetColor(&color(0, 1.));
                ctx.DrawRectangle(&edge, &self.line, 4., None);
                self.line.SetColor(&color(palette.accent, 1.));
                ctx.DrawRectangle(&edge, &self.line, 2., None);
            }
            let result = if let Some(p) = scene.cursor.filter(|p| bounds.contains(p.0, p.1)) {
                self.loupe(&ctx, p, scene.selection, options, palette, neighbors)
            } else {
                Ok(())
            };
            ctx.PopAxisAlignedClip();
            drop(ctx);
            self.canvas.EndDraw()?;
            result
        }
    }

    fn loupe<'a>(
        &self,
        ctx: &ID2D1DeviceContext,
        cursor: (i32, i32),
        selection: Option<Rect>,
        options: &OverlayOptions,
        palette: Palette,
        neighbors: impl Iterator<Item = &'a Surface>,
    ) -> Result<()> {
        let lines = if options.coordinates {
            1 + i32::from(selection.is_some())
        } else {
            0
        };
        let panel = Loupe::layout(self.bounds, cursor, options.zoom, self.scale, lines);
        let box_rect = rect(
            panel.left as f32,
            panel.top as f32,
            panel.width as f32,
            panel.height as f32,
        );
        let x = panel.left + (panel.width - panel.size) / 2;
        let y = panel.top;
        let cell = panel.cell;
        unsafe {
            let brush = &self.line;
            brush.SetColor(&color(palette.surface, 1.));
            ctx.FillRectangle(&box_rect, brush);
            brush.SetColor(&color(0, 1.));
            ctx.DrawRectangle(&box_rect, brush, 4., None);
            for neighbor in neighbors {
                let Some(area) = panel.sample.intersection(neighbor.bounds) else {
                    continue;
                };
                let source = rect(
                    (area.x - neighbor.bounds.x) as f32,
                    (area.y - neighbor.bounds.y) as f32,
                    area.width() as f32,
                    area.height() as f32,
                );
                let destination = rect(
                    (x + (area.x - panel.sample.x) * cell) as f32,
                    (y + (area.y - panel.sample.y) * cell) as f32,
                    area.width() as f32 * cell as f32,
                    area.height() as f32 * cell as f32,
                );
                ctx.DrawBitmap(
                    &neighbor.frozen,
                    Some(&destination),
                    1.,
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    Some(&source),
                    None,
                );
            }
            if options.grid && cell >= 3 {
                brush.SetColor(&color(0, 0.38));
                for d in (cell..panel.size).step_by(cell as usize) {
                    ctx.FillRectangle(
                        &rect((x + d) as f32, y as f32, 1., panel.size as f32),
                        brush,
                    );
                    ctx.FillRectangle(
                        &rect(x as f32, (y + d) as f32, panel.size as f32, 1.),
                        brush,
                    );
                }
            }
            let offset = (panel.size - cell) / 2;
            let middle = rect(
                (x + offset) as f32,
                (y + offset) as f32,
                cell as f32,
                cell as f32,
            );
            brush.SetColor(&color(0, 1.));
            ctx.DrawRectangle(&middle, brush, 3., None);
            brush.SetColor(&color(0xffffff, 1.));
            ctx.DrawRectangle(&middle, brush, 1., None);
            brush.SetColor(&color(palette.accent, 1.));
            ctx.DrawRectangle(&box_rect, brush, 1., None);
            if lines > 0 {
                if self.text.get().is_none() {
                    let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
                    let format = factory.CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        12. * self.scale,
                        w!(""),
                    )?;
                    format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                    format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    self.text.set((factory, format)).ok();
                }
                brush.SetColor(&color(palette.text, 1.));
                let mut top = (panel.top + panel.size) as f32;
                let mut write = |s: String| -> Result<()> {
                    let line = rect(
                        panel.left as f32,
                        top,
                        panel.width as f32,
                        (20. * self.scale).ceil(),
                    );
                    let (factory, format) = self.text.get().unwrap();
                    let layout = crate::typography::layout(
                        factory,
                        &s.encode_utf16().collect::<Vec<_>>(),
                        format,
                        line.right - line.left,
                        line.bottom - line.top,
                    )?;
                    ctx.DrawTextLayout(
                        windows_numerics::Vector2 {
                            x: line.left,
                            y: line.top,
                        },
                        &layout,
                        brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    );
                    top = line.bottom;
                    Ok(())
                };
                if options.coordinates {
                    write(crate::i18n::pointer(cursor.0, cursor.1))?;
                }
                if let Some(r) = selection {
                    write(crate::i18n::dimensions(r.width(), r.height()))?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monitor_mode_and_loupe_updates_only_damage_changed_pixels() {
        let options = OverlayOptions::default();
        let a = Rect {
            x: -1920,
            y: 0,
            right: 0,
            bottom: 1080,
        };
        let b = Rect {
            x: 0,
            y: 0,
            right: 1920,
            bottom: 1080,
        };
        let screen = Scene {
            selection: Some(a),
            cursor: None,
        };
        let all = Scene {
            selection: Some(a.union(b)),
            cursor: None,
        };
        assert_eq!(damage(a, 1., screen, all, &options), None);
        assert_eq!(damage(b, 1., screen, all, &options), Some(b));
        let area = |x| Scene {
            selection: None,
            cursor: Some((x, 500)),
        };
        let r = damage(a, 1., area(-900), area(-899), &options).unwrap();
        assert!(r.width() < 200 && r.height() < 200);
        assert_eq!(damage(b, 1., area(-900), area(-899), &options), None);
        for monitor in [a, b] {
            assert!(damage(monitor, 1., area(-1), area(0), &options).is_some());
        }
    }

    #[test]
    #[ignore = "renders color patches in a small real DirectComposition window and reads them through WGC"]
    fn composition_preserves_source_colors_and_partial_updates() -> Result<()> {
        use crate::{capture, frame::Alpha, winui::*};
        use windows_sys::Win32::{
            Graphics::Dwm::DwmFlush,
            UI::{HiDpi::*, WindowsAndMessaging::*},
        };
        let _apartment = capture::Apartment::new()?;
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let m = &capture::monitors()?[0];
        let (x, y) = (m.bounds.x + 50, m.bounds.y + 50);
        let bounds = Rect {
            x,
            y,
            right: x + 160,
            bottom: y + 96,
        };
        let g = Graphics::new()?;
        for color in [Color::Sdr(None), Color::ScRgb] {
            let win = window(
                "STATIC",
                "Zeuxis composition fixture",
                WS_POPUP,
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                [x, y, 160, 96],
                std::ptr::null_mut(),
            )?;
            let mut pixels = Vec::new();
            for _ in 0..96 {
                for col in 0..160 {
                    if color == Color::ScRgb {
                        let red: u16 = if col < 80 { 0x4000 } else { 0x3400 };
                        pixels.extend(
                            [red, 0x3800, 0x3c00, 0x3c00]
                                .into_iter()
                                .flat_map(u16::to_le_bytes),
                        );
                    } else {
                        pixels.extend([24, 80, if col < 80 { 255 } else { 100 }, 255]);
                    }
                }
            }
            let frame = Frame::new(bounds, color.clone(), Alpha::Opaque, pixels, 0)?;
            let surface = g.surface(win.0 as _, &frame)?;
            let scene = Scene {
                selection: Some(bounds),
                cursor: None,
            };
            let draw = |r, scene| -> Result<()> {
                surface.draw(
                    r,
                    scene,
                    &OverlayOptions::default(),
                    Palette::LIGHT,
                    std::iter::once(&surface),
                )?;
                g.commit()?;
                g.wait_for_first_frame()?;
                Ok(())
            };
            draw(bounds, scene)?;
            unsafe {
                ShowWindow(win.0, SW_SHOWNOACTIVATE);
                DwmFlush();
            }
            let read = || {
                capture::window_frame(
                    win.0 as _,
                    color.clone(),
                    false,
                    crate::settings::WindowFraming::Window,
                )
            };
            let pixel = |f: &Frame, px: usize| {
                let i = (48 * f.bounds.width() + px) * color.stride();
                f.pixels[i..i + color.stride()].to_vec()
            };
            let full = read()?;
            for px in [40, 120] {
                assert_eq!(
                    pixel(&full, px),
                    pixel(&frame, px),
                    "first {color:?} frame at {px}"
                );
            }
            // Exercise a nonzero update origin; the other patch stays resident in DWM.
            draw(
                Rect {
                    x: x + 80,
                    ..bounds
                },
                Scene::default(),
            )?;
            unsafe {
                DwmFlush();
            }
            let partial = read()?;
            assert_eq!(pixel(&partial, 40), pixel(&full, 40));
            assert_ne!(pixel(&partial, 120), pixel(&full, 120));
        }
        Ok(())
    }
    #[test]
    fn loupe_keeps_physical_center_across_display_edges() {
        let monitors = [
            Rect {
                x: -1200,
                y: -200,
                right: 0,
                bottom: 700,
            },
            Rect {
                x: 0,
                y: 0,
                right: 1920,
                bottom: 1080,
            },
        ];
        for (bounds, scale, x, y) in [
            (monitors[0], 1.5, -1, 2),
            (monitors[1], 1., 0, 2),
            (monitors[1], 2., 1919, 1079),
        ] {
            let p = Loupe::layout(bounds, (x, y), 8, scale, 2);
            assert_eq!(p.sample.x + p.sample.width() as i32 / 2, x);
            assert_eq!(p.sample.y + p.sample.height() as i32 / 2, y);
            assert!(
                p.left >= 0
                    && p.top >= 0
                    && p.left + p.width <= bounds.width() as i32
                    && p.top + p.height <= bounds.height() as i32
            );
            if x.abs() <= 1 {
                assert!(monitors.iter().all(|r| p.sample.intersection(*r).is_some()));
            }
        }
    }
}
