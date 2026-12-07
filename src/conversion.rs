// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use crate::frame::{Multi, arrange};
use exr::prelude::f16;

unsafe extern "C" {
    fn zx_to_srgb(
        pixels: *const u8,
        w: u32,
        h: u32,
        profile: *const u8,
        len: u32,
        out: *mut u8,
    ) -> i32;
}

pub(super) enum Prepared {
    Frame(Frame),
    // Unsigned 16-bit RGBA in little-endian order; JXL can also store
    // associated alpha. PNG receives only straight/opaque samples.
    U16(Vec<u8>, Vec<u8>, bool),
}

fn resolved_depth(f: &Frame, depth: Depth) -> Depth {
    match (depth, &f.color) {
        (Depth::Source, Color::ScRgb) => Depth::F16,
        (Depth::Source, Color::Sdr(_)) => Depth::U8,
        _ => depth,
    }
}
pub(super) fn requirements(f: &Frame, output: &FileOutput, codec: Codec) -> Result<Vec<Loss>> {
    let depth = resolved_depth(f, output.depth);
    let alpha = if matches!(output.alpha, AlphaMode::Black | AlphaMode::White) {
        Alpha::Opaque
    } else if output.alpha == AlphaMode::Straight && f.alpha == Alpha::Associated {
        Alpha::Straight
    } else {
        f.alpha
    };
    ensure!(
        codec.accepts(depth, output.color)
            && match codec {
                Codec::WebP =>
                    alpha != Alpha::Associated
                        && f.bounds.width() <= 16383
                        && f.bounds.height() <= 16383,
                Codec::Jpeg =>
                    alpha == Alpha::Opaque
                        && f.bounds.width() <= 65535
                        && f.bounds.height() <= 65535,
                Codec::Jxl => true,
                Codec::Png => alpha != Alpha::Associated,
                Codec::Exr => alpha != Alpha::Straight,
            },
        "Encoder cannot preserve the selected depth, dimensions, or alpha mode"
    );
    let mut losses = Vec::new();
    let sdr_conversion = f.color == Color::ScRgb && depth != Depth::F16;
    if sdr_conversion {
        losses.extend([Loss::ToneMap, Loss::Depth]);
    }
    if depth == Depth::F16 && f.color != Color::ScRgb {
        losses.extend([Loss::Depth, Loss::Color]);
    }
    let flatten =
        matches!(output.alpha, AlphaMode::Black | AlphaMode::White) && f.alpha != Alpha::Opaque;
    if !f.color.profile().is_empty()
        && (output.color == ColorMode::Srgb || depth == Depth::F16 || flatten)
        && !losses.contains(&Loss::Color)
    {
        losses.push(Loss::Color);
    }
    if alpha != f.alpha
        || (alpha == Alpha::Associated && f.color != Color::ScRgb && depth == Depth::F16)
    {
        losses.push(Loss::Alpha);
    }
    if codec == Codec::Jpeg
        || codec == Codec::Jxl && !output.encoder.jxl_lossless
        || codec == Codec::WebP && !output.encoder.webp_lossless
    {
        losses.push(Loss::Compression);
    }
    Ok(losses)
}

fn to_linear(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
fn to_encoded(x: f32) -> f32 {
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    }
}
fn unit(x: f32) -> f32 {
    if x.is_nan() { 0. } else { x.clamp(0., 1.) }
}
// Map extended linear light to SDR using a hue-preserving shoulder. Values
// below the knee retain their linear intensity; highlights converge on white.
fn tone(rgb: &mut [f32; 3]) {
    for c in rgb.iter_mut() {
        *c = if c.is_nan() { 0. } else { c.clamp(0., 65504.) };
    }
    let peak = rgb.iter().copied().fold(0., f32::max);
    if peak > 0.75 {
        let above = peak - 0.75;
        let scale = (0.75 + 0.25 * above / (above + 0.25)) / peak;
        rgb.iter_mut().for_each(|c| *c *= scale);
    }
}
fn straight_rgb(p: &[u8], alpha: Alpha) -> [f32; 3] {
    let scale = if alpha == Alpha::Associated {
        f32::from(p[3])
    } else {
        255.
    };
    if scale == 0. {
        [0.; 3]
    } else {
        [p[2], p[1], p[0]].map(|n| unit(f32::from(n) / scale))
    }
}
fn icc_to_srgb(f: &Frame) -> Result<Vec<[u16; 4]>> {
    let source: Vec<_> = f
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let [r, g, b] = straight_rgb(p, f.alpha).map(|v| (v * 65535.).round() as u16);
            [r, g, b, u16::from(p[3]) * 257]
        })
        .collect();
    let mut result = vec![[0; 4]; source.len()];
    let icc = f.color.profile();
    let hr = unsafe {
        zx_to_srgb(
            source.as_ptr().cast(),
            f.bounds.width() as _,
            f.bounds.height() as _,
            icc.as_ptr(),
            icc.len().try_into()?,
            result.as_mut_ptr().cast(),
        )
    };
    ensure!(
        hr >= 0,
        "Windows could not convert the source ICC profile to sRGB ({hr:#x})"
    );
    Ok(result)
}
pub(super) fn prepare(f: &Frame, output: &FileOutput) -> Result<Prepared> {
    let depth = resolved_depth(f, output.depth);
    let flatten =
        matches!(output.alpha, AlphaMode::Black | AlphaMode::White) && f.alpha != Alpha::Opaque;
    let change_alpha =
        flatten || f.alpha == Alpha::Associated && output.alpha == AlphaMode::Straight;
    let transform_icc = !f.color.profile().is_empty()
        && (depth == Depth::F16 || output.color == ColorMode::Srgb || flatten);
    if !change_alpha
        && !transform_icc
        && ((depth == Depth::F16 && f.color == Color::ScRgb)
            || (depth == Depth::U8 && f.color != Color::ScRgb))
    {
        return Ok(Prepared::Frame(f.clone()));
    }
    let associated = f.alpha == Alpha::Associated && output.alpha == AlphaMode::Source;
    if depth == Depth::U16 && f.color != Color::ScRgb && !change_alpha && !transform_icc {
        let pixels = f
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[2], p[1], p[1], p[0], p[0], p[3], p[3]])
            .collect();
        return Ok(Prepared::U16(
            pixels,
            f.color.profile().to_vec(),
            associated,
        ));
    }
    let sdr = transform_icc.then(|| icc_to_srgb(f)).transpose()?;
    let profile = if transform_icc {
        &[][..]
    } else {
        f.color.profile()
    };
    let count = f.pixels.len() / f.color.stride();
    let extended = depth != Depth::F16
        && f.color == Color::ScRgb
        && f.pixels.as_chunks::<8>().0.iter().any(|p| {
            if f16::from_le_bytes([p[6], p[7]]).to_f32() <= 0. {
                return false;
            }
            let a = if f.alpha == Alpha::Associated {
                f16::from_le_bytes([p[6], p[7]]).to_f32()
            } else {
                1.
            };
            p[..6]
                .as_chunks::<2>()
                .0
                .iter()
                .any(|v| f16::from_le_bytes(*v).to_f32() > a)
        });
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(
        count
            .checked_mul(if depth == Depth::U8 { 4 } else { 8 })
            .ok_or_else(|| anyhow::anyhow!("Converted image is too large"))?,
    )?;
    for i in 0..count {
        let (mut rgb, mut a) = if f.color == Color::ScRgb {
            let p = &f.pixels[i * 8..][..8];
            let channel =
                |c: usize| f16::from_bits(u16::from_le_bytes([p[c * 2], p[c * 2 + 1]])).to_f32();
            let a = unit(channel(3));
            let mut rgb = [channel(0), channel(1), channel(2)];
            if f.alpha == Alpha::Associated {
                for c in &mut rgb {
                    *c = if a > 0. { *c / a } else { 0. };
                }
            }
            (rgb, a)
        } else {
            let p = &f.pixels[i * 4..][..4];
            let encoded = if let Some(converted) = &sdr {
                let [r, g, b, _] = converted[i];
                [r, g, b].map(|n| f32::from(n) / 65535.)
            } else {
                straight_rgb(p, f.alpha)
            };
            (
                if depth == Depth::F16 || flatten {
                    encoded.map(to_linear)
                } else {
                    encoded
                },
                f32::from(p[3]) / 255.,
            )
        };
        if extended {
            tone(&mut rgb);
        }
        if flatten {
            let bg = if output.alpha == AlphaMode::White {
                1.
            } else {
                0.
            };
            for c in &mut rgb {
                *c = if a == 0. { bg } else { *c * a + bg * (1. - a) };
            }
            a = 1.;
        }
        if depth != Depth::F16 && (f.color == Color::ScRgb || flatten) {
            rgb = rgb.map(to_encoded);
        }
        if associated {
            rgb = rgb.map(|v| v * a);
        }
        match depth {
            Depth::F16 => {
                for value in [rgb[0], rgb[1], rgb[2], a] {
                    bytes.extend(f16::from_f32(value).to_bits().to_le_bytes());
                }
            }
            Depth::U16 => {
                for value in [rgb[0], rgb[1], rgb[2], a] {
                    bytes.extend(((unit(value) * 65535.).round() as u16).to_le_bytes());
                }
            }
            _ => bytes.extend([rgb[2], rgb[1], rgb[0], a].map(|v| (unit(v) * 255.).round() as u8)),
        }
    }
    if depth == Depth::U16 {
        return Ok(Prepared::U16(bytes, profile.to_vec(), associated));
    }
    let color = if depth == Depth::F16 {
        Color::ScRgb
    } else if !profile.is_empty() {
        f.color.clone()
    } else {
        Color::Sdr(None)
    };
    let alpha = if associated {
        Alpha::Associated
    } else {
        Alpha::Straight
    };
    Ok(Prepared::Frame(Frame::new(
        f.bounds,
        color,
        alpha,
        bytes,
        f.time_100ns,
    )?))
}
fn clipboard_policy() -> FileOutput {
    FileOutput {
        depth: Depth::U8,
        color: ColorMode::Srgb,
        alpha: AlphaMode::Straight,
        ..Default::default()
    }
}
pub fn clipboard_losses(frames: &[Frame]) -> Result<Vec<Loss>> {
    let mut result = Vec::new();
    for f in frames {
        for loss in requirements(f, &clipboard_policy(), Codec::Png)? {
            if !result.contains(&loss) {
                result.push(loss);
            }
        }
    }
    Ok(result)
}
pub fn preview_srgb(sample: &Frame, alpha: AlphaMode) -> Result<Frame> {
    let mut policy = clipboard_policy();
    if matches!(alpha, AlphaMode::White | AlphaMode::Black) {
        policy.alpha = alpha;
    }
    match prepare(sample, &policy)? {
        Prepared::Frame(frame) => Ok(frame),
        Prepared::U16(..) => unreachable!("the preview policy selects an 8-bit image"),
    }
}
pub fn clipboard_frame(frames: &[Frame]) -> Result<Frame> {
    let converted = frames
        .iter()
        .map(|f| preview_srgb(f, AlphaMode::Straight))
        .collect::<Result<Vec<_>>>()?;
    let area = converted
        .iter()
        .map(|f| f.bounds)
        .reduce(crate::frame::Rect::union)
        .ok_or_else(|| anyhow::anyhow!("Empty capture"))?;
    Ok(arrange(&converted, area, Multi::AlwaysOne)?.remove(0))
}
