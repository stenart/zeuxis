// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(self) -> usize {
        (i64::from(self.right) - i64::from(self.x)).max(0) as usize
    }
    pub fn height(self) -> usize {
        (i64::from(self.bottom) - i64::from(self.y)).max(0) as usize
    }
    pub fn intersection(self, b: Self) -> Option<Self> {
        let r = Self {
            x: self.x.max(b.x),
            y: self.y.max(b.y),
            right: self.right.min(b.right),
            bottom: self.bottom.min(b.bottom),
        };
        (r.x < r.right && r.y < r.bottom).then_some(r)
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        self.x <= x && x < self.right && self.y <= y && y < self.bottom
    }
    pub fn union(self, b: Self) -> Self {
        Self {
            x: self.x.min(b.x),
            y: self.y.min(b.y),
            right: self.right.max(b.right),
            bottom: self.bottom.max(b.bottom),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Color {
    /// Display-encoded 8-bit BGRA, with the device profile when supplied.
    Sdr(Option<Arc<[u8]>>),
    /// Native RGBA binary16, linear Rec.709 / D65, 1.0 = 80 cd/m².
    ScRgb,
}
impl Color {
    pub fn stride(&self) -> usize {
        if matches!(self, Self::ScRgb) { 8 } else { 4 }
    }
    pub fn profile(&self) -> &[u8] {
        match self {
            Self::Sdr(Some(p)) => p,
            _ => &[],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alpha {
    Opaque,
    Straight,
    Associated,
}

#[derive(Clone)]
pub struct Frame {
    pub bounds: Rect,
    pub color: Color,
    pub alpha: Alpha,
    pub pixels: Arc<Vec<u8>>,
    pub time_100ns: i64,
}
fn byte_count(r: Rect, color: &Color) -> Result<usize> {
    r.width()
        .checked_mul(r.height())
        .and_then(|n| n.checked_mul(color.stride()))
        .filter(|&n| n > 0)
        .ok_or_else(|| anyhow::anyhow!("Invalid capture dimensions"))
}
fn zeroed(size: usize) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(size)?;
    v.resize(size, 0);
    Ok(v)
}
impl Frame {
    /// Composite in the capture's native sample space. Associated RGB
    /// already contains its contribution over black, including extended HDR.
    pub fn flatten_black(&mut self) {
        if self.alpha == Alpha::Opaque {
            return;
        }
        let pixels = Arc::make_mut(&mut self.pixels);
        match self.color {
            Color::Sdr(_) => {
                for p in pixels.as_chunks_mut::<4>().0 {
                    let alpha = p[3];
                    if self.alpha == Alpha::Straight {
                        for value in &mut p[..3] {
                            *value = ((u16::from(*value) * u16::from(alpha) + 127) / 255) as u8;
                        }
                    }
                    p[3] = 255;
                }
            }
            Color::ScRgb => {
                use exr::prelude::f16;
                for p in pixels.as_chunks_mut::<8>().0 {
                    let alpha = f16::from_le_bytes([p[6], p[7]]).to_f32().clamp(0., 1.);
                    if self.alpha == Alpha::Straight && alpha != 1. {
                        if alpha.is_nan() || alpha == 0. {
                            p[..6].fill(0);
                        } else {
                            for channel in p[..6].as_chunks_mut::<2>().0 {
                                let value = f16::from_le_bytes(*channel).to_f32() * alpha;
                                *channel = f16::from_f32(value).to_le_bytes();
                            }
                        }
                    }
                    p[6..].copy_from_slice(&f16::ONE.to_le_bytes());
                }
            }
        }
        self.alpha = Alpha::Opaque;
    }

    pub fn new(
        bounds: Rect,
        color: Color,
        association: Alpha,
        pixels: Vec<u8>,
        time_100ns: i64,
    ) -> Result<Self> {
        ensure!(
            byte_count(bounds, &color)? == pixels.len(),
            "Capture buffer dimensions disagree"
        );
        let opaque = match color {
            Color::Sdr(_) => pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            Color::ScRgb => pixels
                .as_chunks::<8>()
                .0
                .iter()
                .all(|p| p[6..8] == [0, 0x3c]),
        };
        Ok(Self {
            bounds,
            color,
            alpha: if opaque { Alpha::Opaque } else { association },
            pixels: pixels.into(),
            time_100ns,
        })
    }
    fn copy_into(&self, part: Rect, dest: &mut [u8], canvas: Rect) {
        let bpp = self.color.stride();
        for row in 0..part.height() {
            let src = (self.bounds.width() * ((part.y - self.bounds.y) as usize + row)
                + (part.x - self.bounds.x) as usize)
                * bpp;
            let dst = (canvas.width() * ((part.y - canvas.y) as usize + row)
                + (part.x - canvas.x) as usize)
                * bpp;
            let len = part.width() * bpp;
            dest[dst..dst + len].copy_from_slice(&self.pixels[src..src + len]);
        }
    }
    pub fn crop(&self, part: Rect) -> Result<Self> {
        ensure!(
            self.bounds.intersection(part) == Some(part),
            "Crop outside the capture"
        );
        if self.bounds == part {
            return Ok(self.clone());
        }
        let mut pixels = zeroed(byte_count(part, &self.color)?)?;
        self.copy_into(part, &mut pixels, part);
        Self::new(
            part,
            self.color.clone(),
            self.alpha,
            pixels,
            self.time_100ns,
        )
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Multi {
    #[default]
    CombineWhenExact,
    AlwaysOne,
    PerDisplay,
    Disabled,
}

pub fn arrange(frames: &[Frame], region: Rect, policy: Multi) -> Result<Vec<Frame>> {
    let parts: Vec<_> = frames
        .iter()
        .filter_map(|f| Some((f, f.bounds.intersection(region)?)))
        .collect();
    ensure!(
        !parts.is_empty(),
        "The selection does not intersect a display"
    );
    if parts.len() == 1 {
        return Ok(vec![parts[0].0.crop(parts[0].1)?]);
    }
    ensure!(
        policy != Multi::Disabled,
        "Multi-screen captures are disabled"
    );
    let first = parts[0].0;
    let mut alpha = Alpha::Opaque;
    let compatible = parts.iter().all(|(f, _)| {
        if f.color != first.color
            || (alpha != Alpha::Opaque && f.alpha != Alpha::Opaque && alpha != f.alpha)
        {
            return false;
        }
        if f.alpha != Alpha::Opaque {
            alpha = f.alpha
        }
        true
    });
    if policy == Multi::PerDisplay || (!compatible && policy == Multi::CombineWhenExact) {
        return parts.iter().map(|(f, r)| f.crop(*r)).collect();
    }
    if !compatible {
        bail!(
            "These displays have different color or alpha encodings. Select Combine when exact or Always per display in Settings."
        )
    }
    let mut pixels = zeroed(byte_count(region, &first.color)?)?;
    for (f, r) in parts {
        f.copy_into(r, &mut pixels, region)
    }
    if alpha == Alpha::Opaque {
        alpha = if first.color == Color::ScRgb {
            Alpha::Associated
        } else {
            Alpha::Straight
        }
    }
    Ok(vec![Frame::new(
        region,
        first.color.clone(),
        alpha,
        pixels,
        first.time_100ns,
    )?])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn black_matte_keeps_precision_and_respects_association() -> Result<()> {
        let bounds = Rect {
            x: 2,
            y: -1,
            right: 3,
            bottom: 0,
        };
        let profiled = Color::Sdr(Some(Arc::from([7, 3, 1])));
        for (association, expected) in [
            (Alpha::Straight, [100, 2, 0, 255]),
            (Alpha::Associated, [200, 3, 0, 255]),
        ] {
            let source = Frame::new(
                bounds,
                profiled.clone(),
                association,
                vec![200, 3, 0, 128],
                27,
            )?;
            let mut matte = source.clone();
            matte.flatten_black();
            assert_eq!(matte.pixels.as_slice(), expected);
            assert_eq!(
                (matte.bounds, &matte.color, matte.time_100ns, matte.alpha),
                (bounds, &profiled, 27, Alpha::Opaque)
            );
            assert_eq!(source.pixels[3], 128);
        }
        for (association, expected) in [
            (Alpha::Straight, [0xbc00, 0x4000, 0, 0x3c00]),
            (Alpha::Associated, [0xc000, 0x4400, 0, 0x3c00]),
        ] {
            let mut hdr = Frame::new(
                bounds,
                Color::ScRgb,
                association,
                [0xc000u16, 0x4400, 0, 0x3800]
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
                1,
            )?;
            hdr.flatten_black();
            assert_eq!(
                hdr.pixels
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(hdr.color, Color::ScRgb);
        }
        Ok(())
    }
    #[test]
    fn mixed_hdr_and_sdr_intersections_keep_their_own_pixels_and_encoding() {
        let first = Frame::new(
            Rect {
                x: -1,
                y: 0,
                right: 0,
                bottom: 2,
            },
            Color::Sdr(None),
            Alpha::Straight,
            vec![1, 2, 3, 255, 4, 5, 6, 255],
            1,
        )
        .unwrap();
        let next = Frame::new(
            Rect {
                x: 0,
                y: 1,
                right: 2,
                bottom: 2,
            },
            Color::ScRgb,
            Alpha::Associated,
            [0x4000u16, 0xb800, 0, 0x3c00, 0, 0, 0, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
            2,
        )
        .unwrap();
        let r = Rect {
            x: -1,
            y: 1,
            right: 1,
            bottom: 2,
        };
        let frames = [first, next];
        for policy in [Multi::CombineWhenExact, Multi::PerDisplay] {
            let parts = arrange(&frames, r, policy).unwrap();
            assert_eq!(parts.len(), 2);
            for (part, ext) in parts.iter().zip(["webp", "jxl"]) {
                assert_eq!(part.bounds.width(), 1);
                let image = crate::codec::encode(part).unwrap();
                assert_eq!(image.ext, ext);
                crate::codec::verify(part, &image.bytes, ext).unwrap();
            }
        }
        assert!(arrange(&frames, r, Multi::AlwaysOne).is_err());
        assert!(arrange(&frames, r, Multi::Disabled).is_err());
    }
    #[test]
    fn stitch_in_physical_coordinates_and_apply_all_four_policies() {
        let a = Frame::new(
            Rect {
                x: -2,
                y: 0,
                right: 0,
                bottom: 1,
            },
            Color::Sdr(None),
            Alpha::Straight,
            vec![1, 2, 3, 255, 4, 5, 6, 255],
            14,
        )
        .unwrap();
        let b = Frame::new(
            Rect {
                x: 1,
                y: 0,
                right: 2,
                bottom: 1,
            },
            Color::Sdr(None),
            Alpha::Straight,
            vec![7, 8, 9, 255],
            18,
        )
        .unwrap();
        let area = Rect {
            x: -1,
            y: 0,
            right: 2,
            bottom: 1,
        };
        let frames = [a, b];
        let out = arrange(&frames, area, Multi::AlwaysOne).unwrap();
        assert_eq!(&*out[0].pixels, &[4, 5, 6, 255, 0, 0, 0, 0, 7, 8, 9, 255]);
        assert_eq!(arrange(&frames, area, Multi::PerDisplay).unwrap().len(), 2);
        assert!(arrange(&frames, area, Multi::Disabled).is_err());
        let mut mixed = frames.clone();
        mixed[1].color = Color::Sdr(Some(vec![1, 2, 3].into()));
        assert_eq!(
            arrange(&mixed, area, Multi::CombineWhenExact)
                .unwrap()
                .len(),
            2
        );
        assert!(arrange(&mixed, area, Multi::AlwaysOne).is_err());
    }
}
