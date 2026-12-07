// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::frame::{Alpha, Color, Frame};
use crate::output_types::*;
use anyhow::{Context, Result, bail, ensure};
use std::{borrow::Cow, io::Cursor, ptr, slice};
#[path = "conversion.rs"]
mod conversion;
pub use conversion::{clipboard_frame, clipboard_losses, preview_srgb};

#[repr(C)]
struct Bytes {
    data: *mut u8,
    size: usize,
}
unsafe extern "C" {
    fn zx_free(data: *mut u8);
    fn zx_webp(
        src: *const u8,
        w: i32,
        h: i32,
        icc: *const u8,
        len: usize,
        lossless: i32,
        quality: f32,
        effort: i32,
        with_alpha: i32,
        out: *mut Bytes,
    ) -> i32;
    fn zx_jxl(
        src: *const u8,
        size: usize,
        w: u32,
        h: u32,
        fp: i32,
        assoc: i32,
        with_alpha: i32,
        icc: *const u8,
        len: usize,
        lossless: i32,
        distance: f32,
        effort: i32,
        out: *mut Bytes,
    ) -> i32;
    fn zx_check_webp(
        file: *const u8,
        len: usize,
        src: *const u8,
        w: i32,
        h: i32,
        icc: *const u8,
        n: usize,
        with_alpha: i32,
    ) -> i32;
    fn zx_check_jxl(
        file: *const u8,
        len: usize,
        src: *const u8,
        size: usize,
        w: u32,
        h: u32,
        fp: i32,
        assoc: i32,
        icc: *const u8,
        n: usize,
        with_alpha: i32,
    ) -> i32;
    fn zx_jpeg(
        bgr: *const u8,
        w: u32,
        h: u32,
        quality: u32,
        subsampling: u8,
        icc: *const u8,
        len: u32,
        out: *mut Bytes,
    ) -> i32;
    fn zx_read_jpeg(
        data: *const u8,
        len: u32,
        w: u32,
        h: u32,
        icc: *const u8,
        icc_size: u32,
    ) -> i32;
}
pub struct Encoded {
    pub ext: &'static str,
    pub bytes: Vec<u8>,
}
fn native(call: impl FnOnce(*mut Bytes) -> i32) -> Result<Vec<u8>> {
    let mut b = Bytes {
        data: ptr::null_mut(),
        size: 0,
    };
    ensure!(call(&mut b) != 0, "Native encoder declined the frame");
    let data = unsafe { slice::from_raw_parts(b.data, b.size).to_vec() };
    unsafe { zx_free(b.data) };
    Ok(data)
}
fn rgba(f: &Frame) -> Cow<'_, [u8]> {
    if f.color == Color::ScRgb {
        return Cow::Borrowed(&f.pixels);
    }
    let mut data = f.pixels.to_vec();
    for p in data.as_chunks_mut::<4>().0 {
        p.swap(0, 2)
    }
    Cow::Owned(data)
}
fn channel_bytes(rgba: &[u8], sample_bytes: usize, with_alpha: bool) -> Cow<'_, [u8]> {
    if with_alpha {
        return Cow::Borrowed(rgba);
    }
    let pixels = rgba.chunks_exact(4 * sample_bytes);
    let mut rgb = Vec::with_capacity(pixels.len() * 3 * sample_bytes);
    for pixel in pixels {
        rgb.extend_from_slice(&pixel[..3 * sample_bytes]);
    }
    Cow::Owned(rgb)
}
fn webp_with(f: &Frame, opts: &EncoderOptions, with_alpha: bool) -> Result<Vec<u8>> {
    ensure!(
        matches!(f.color, Color::Sdr(_))
            && f.alpha != Alpha::Associated
            && f.bounds.width() <= 16383
            && f.bounds.height() <= 16383,
        "WebP cannot represent these samples"
    );
    let icc = f.color.profile();
    crate::trace("WebP encode started");
    native(|out| unsafe {
        zx_webp(
            f.pixels.as_ptr(),
            f.bounds.width() as _,
            f.bounds.height() as _,
            icc.as_ptr(),
            icc.len(),
            opts.webp_lossless.into(),
            f32::from(opts.webp_quality),
            i32::from(opts.webp_effort),
            with_alpha.into(),
            out,
        )
    })
}
fn jxl_with(f: &Frame, opts: &EncoderOptions, with_alpha: bool) -> Result<Vec<u8>> {
    let rgba = rgba(f);
    let input = channel_bytes(&rgba, f.color.stride() / 4, with_alpha);
    let icc = f.color.profile();
    // Non-finite values have no portable JPEG XL round-trip guarantee.
    if f.color == Color::ScRgb {
        ensure!(
            !input
                .as_chunks::<2>()
                .0
                .iter()
                .any(|v| u16::from_le_bytes([v[0], v[1]]) & 0x7c00 == 0x7c00),
            "Non-finite half samples require OpenEXR"
        )
    }
    crate::trace("JPEG XL encode started");
    native(|out| unsafe {
        zx_jxl(
            input.as_ptr(),
            input.len(),
            f.bounds.width() as _,
            f.bounds.height() as _,
            i32::from(f.color == Color::ScRgb),
            i32::from(f.alpha == Alpha::Associated),
            with_alpha.into(),
            icc.as_ptr(),
            icc.len(),
            opts.jxl_lossless.into(),
            opts.jxl_distance,
            i32::from(opts.jxl_effort),
            out,
        )
    })
}
pub fn png(f: &Frame, with_alpha: bool) -> Result<Vec<u8>> {
    png_with(f, &EncoderOptions::default(), with_alpha)
}
fn png_with(f: &Frame, opts: &EncoderOptions, with_alpha: bool) -> Result<Vec<u8>> {
    ensure!(
        matches!(f.color, Color::Sdr(_)) && f.alpha != Alpha::Associated,
        "PNG cannot represent the native sample or alpha encoding"
    );
    png_buffer(
        f.bounds.width(),
        f.bounds.height(),
        &channel_bytes(&rgba(f), 1, with_alpha),
        f.color.profile(),
        png::BitDepth::Eight,
        with_alpha,
        opts,
    )
}
fn png_buffer(
    w: usize,
    h: usize,
    samples: &[u8],
    icc: &[u8],
    depth: png::BitDepth,
    with_alpha: bool,
    opts: &EncoderOptions,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut info = png::Info::with_size(w as _, h as _);
    info.color_type = if with_alpha {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    };
    info.bit_depth = depth;
    if icc.is_empty() {
        info.srgb = Some(png::SrgbRenderingIntent::Perceptual)
    } else {
        info.icc_profile = Some(Cow::Borrowed(icc))
    }
    let mut encoder = png::Encoder::with_info(&mut data, info)?;
    encoder.set_compression(match opts.png_compression {
        PngCompression::Fast => png::Compression::Fast,
        PngCompression::Best => png::Compression::High,
        PngCompression::Default => png::Compression::Balanced,
    });
    encoder.set_filter(match opts.png_filter {
        PngFilter::None => png::Filter::NoFilter,
        PngFilter::Sub => png::Filter::Sub,
        PngFilter::Up => png::Filter::Up,
        PngFilter::Average => png::Filter::Avg,
        PngFilter::Paeth => png::Filter::Paeth,
    });
    let mut writer = encoder.write_header()?;
    writer.write_image_data(samples)?;
    writer.finish()?;
    Ok(data)
}
#[cfg(test)]
pub fn encode(f: &Frame) -> Result<Encoded> {
    let mut errors = Vec::new();
    let opts = EncoderOptions::default();
    for (ext, func) in [
        (
            "webp",
            webp_with as fn(&Frame, &EncoderOptions, bool) -> Result<Vec<u8>>,
        ),
        ("jxl", jxl_with),
        ("png", png_with),
    ] {
        match func(f, &opts, f.alpha != Alpha::Opaque) {
            Ok(bytes) => return Ok(Encoded { ext, bytes }),
            Err(e) => errors.push(format!("{ext}: {e}")),
        }
    }
    bail!("{}", errors.join("\n"))
}
pub fn requirements(
    f: &Frame,
    output: &FileOutput,
    codec: Codec,
    require_alpha: bool,
) -> Result<Vec<Loss>> {
    if require_alpha {
        ensure!(
            codec != Codec::Jpeg
                && !(codec == Codec::WebP
                    && (f.alpha == Alpha::Opaque
                        || matches!(output.alpha, AlphaMode::Black | AlphaMode::White))),
            "This encoder cannot retain the requested alpha channel"
        );
    }
    conversion::requirements(f, output, codec)
}
pub fn configured(
    f: &Frame,
    output: &FileOutput,
    codec: Codec,
    check: bool,
    require_alpha: bool,
) -> Result<Encoded> {
    requirements(f, output, codec, require_alpha)?;
    let opts = &output.encoder;
    let w = f.bounds.width() as u32;
    let h = f.bounds.height() as u32;
    let prepared = conversion::prepare(f, output)?;
    if let conversion::Prepared::U16(mut rgba, icc, associated) = prepared {
        let with_alpha =
            require_alpha || rgba.as_chunks::<8>().0.iter().any(|p| p[6..] != [255, 255]);
        let bytes = match codec {
            Codec::Png => {
                for p in rgba.as_chunks_mut::<2>().0 {
                    p.swap(0, 1);
                }
                let samples = channel_bytes(&rgba, 2, with_alpha);
                let bytes = png_buffer(
                    w as _,
                    h as _,
                    &samples,
                    &icc,
                    png::BitDepth::Sixteen,
                    with_alpha,
                    opts,
                )?;
                if check {
                    let mut reader = png::Decoder::new(Cursor::new(&bytes)).read_info()?;
                    let metadata = reader.info().icc_profile.as_deref().unwrap_or_default() == icc
                        && (!icc.is_empty() || reader.info().srgb.is_some());
                    let size = reader
                        .output_buffer_size()
                        .context("Capture is too large")?;
                    let mut out = vec![0; size];
                    let info = reader.next_frame(&mut out)?;
                    ensure!(
                        metadata
                            && info.width == w
                            && info.height == h
                            && info.bit_depth == png::BitDepth::Sixteen
                            && info.color_type
                                == if with_alpha {
                                    png::ColorType::Rgba
                                } else {
                                    png::ColorType::Rgb
                                }
                            && out == samples.as_ref(),
                        "Converted PNG verification failed"
                    );
                }
                bytes
            }
            Codec::Jxl => {
                let samples = channel_bytes(&rgba, 2, with_alpha);
                let bytes = native(|out| unsafe {
                    zx_jxl(
                        samples.as_ptr(),
                        samples.len(),
                        w,
                        h,
                        2,
                        associated.into(),
                        with_alpha.into(),
                        icc.as_ptr(),
                        icc.len(),
                        opts.jxl_lossless.into(),
                        opts.jxl_distance,
                        opts.jxl_effort.into(),
                        out,
                    )
                })?;
                if check {
                    let source = if opts.jxl_lossless {
                        rgba.as_ptr()
                    } else {
                        ptr::null()
                    };
                    ensure!(
                        unsafe {
                            zx_check_jxl(
                                bytes.as_ptr(),
                                bytes.len(),
                                source,
                                rgba.len(),
                                w,
                                h,
                                2,
                                associated.into(),
                                icc.as_ptr(),
                                icc.len(),
                                with_alpha.into(),
                            )
                        } != 0,
                        "Converted JPEG XL verification failed"
                    );
                }
                bytes
            }
            _ => bail!("Encoder does not support unsigned 16-bit samples"),
        };
        return Ok(Encoded {
            ext: if codec == Codec::Jxl { "jxl" } else { "png" },
            bytes,
        });
    }
    let conversion::Prepared::Frame(prepared) = prepared else {
        unreachable!()
    };
    let icc = prepared.color.profile();
    let with_alpha = require_alpha || prepared.alpha != Alpha::Opaque;
    let encoded = match codec {
        Codec::WebP => Encoded {
            ext: "webp",
            bytes: webp_with(&prepared, opts, with_alpha)?,
        },
        Codec::Jxl => Encoded {
            ext: "jxl",
            bytes: jxl_with(&prepared, opts, with_alpha)?,
        },
        Codec::Png => Encoded {
            ext: "png",
            bytes: png_with(&prepared, opts, with_alpha)?,
        },
        Codec::Exr => crate::openexr::encode_with(&prepared, opts.exr_compression, with_alpha)?,
        Codec::Jpeg => {
            let bgr: Vec<_> = prepared
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect();
            let subsampling = match opts.jpeg_subsampling {
                Subsampling::S444 => 3,
                Subsampling::S422 => 2,
                Subsampling::S420 => 1,
            };
            let mut result = Bytes {
                data: ptr::null_mut(),
                size: 0,
            };
            let hr = unsafe {
                zx_jpeg(
                    bgr.as_ptr(),
                    w,
                    h,
                    u32::from(opts.jpeg_quality),
                    subsampling,
                    icc.as_ptr(),
                    icc.len().try_into()?,
                    &mut result,
                )
            };
            ensure!(hr >= 0, "Windows JPEG encoding failed ({hr:#x})");
            let bytes = unsafe { slice::from_raw_parts(result.data, result.size).to_vec() };
            unsafe { zx_free(result.data) };
            Encoded { ext: "jpg", bytes }
        }
    };
    if check {
        let b = &encoded.bytes;
        match codec {
            Codec::Jpeg => ensure!(
                unsafe {
                    zx_read_jpeg(
                        b.as_ptr(),
                        b.len().try_into()?,
                        w,
                        h,
                        icc.as_ptr(),
                        icc.len().try_into()?,
                    )
                } >= 0,
                "Windows could not decode the JPEG"
            ),
            Codec::WebP if !opts.webp_lossless => ensure!(
                unsafe {
                    zx_check_webp(
                        b.as_ptr(),
                        b.len(),
                        ptr::null(),
                        w as _,
                        h as _,
                        icc.as_ptr(),
                        icc.len(),
                        with_alpha.into(),
                    )
                } != 0,
                "Lossy WebP verification failed"
            ),
            Codec::Jxl if !opts.jxl_lossless => ensure!(
                unsafe {
                    zx_check_jxl(
                        b.as_ptr(),
                        b.len(),
                        ptr::null(),
                        prepared.pixels.len(),
                        w,
                        h,
                        (prepared.color == Color::ScRgb).into(),
                        (prepared.alpha == Alpha::Associated).into(),
                        icc.as_ptr(),
                        icc.len(),
                        with_alpha.into(),
                    )
                } != 0,
                "Lossy JPEG XL verification failed"
            ),
            _ => verify_channels(&prepared, b, encoded.ext, with_alpha)?,
        }
    }
    Ok(encoded)
}
#[cfg(test)]
pub fn verify(f: &Frame, file: &[u8], ext: &str) -> Result<()> {
    verify_channels(f, file, ext, f.alpha != Alpha::Opaque)
}
fn verify_channels(f: &Frame, file: &[u8], ext: &str, with_alpha: bool) -> Result<()> {
    let icc = f.color.profile();
    let w = f.bounds.width() as u32;
    let h = f.bounds.height() as u32;
    let ok = match ext {
        "webp" => unsafe {
            zx_check_webp(
                file.as_ptr(),
                file.len(),
                f.pixels.as_ptr(),
                w as _,
                h as _,
                icc.as_ptr(),
                icc.len(),
                with_alpha.into(),
            ) != 0
        },
        "jxl" => {
            let input = rgba(f);
            unsafe {
                zx_check_jxl(
                    file.as_ptr(),
                    file.len(),
                    input.as_ptr(),
                    input.len(),
                    w,
                    h,
                    i32::from(f.color == Color::ScRgb),
                    i32::from(f.alpha == Alpha::Associated),
                    icc.as_ptr(),
                    icc.len(),
                    with_alpha.into(),
                ) != 0
            }
        }
        "png" => {
            let mut reader = png::Decoder::new(Cursor::new(file)).read_info()?;
            let info = reader.info();
            let meta = info.icc_profile.as_deref().unwrap_or_default() == icc
                && (!icc.is_empty() || info.srgb.is_some());
            let size = reader
                .output_buffer_size()
                .context("Capture is too large")?;
            let mut pixels = vec![0; size];
            let output = reader.next_frame(&mut pixels)?;
            meta && output.width == w
                && output.height == h
                && output.bit_depth == png::BitDepth::Eight
                && output.color_type
                    == if with_alpha {
                        png::ColorType::Rgba
                    } else {
                        png::ColorType::Rgb
                    }
                && pixels.as_slice() == channel_bytes(&rgba(f), 1, with_alpha).as_ref()
        }
        "exr" => return crate::openexr::verify(f, file, with_alpha),
        _ => bail!("Unknown output format"),
    };
    ensure!(
        ok,
        "Decoded {ext} pixels or color metadata differ from the acquired frame"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Rect;
    #[test]
    fn transparency_tracks_pixels_and_explicit_alpha_survives_encoding() -> Result<()> {
        let bounds = Rect {
            x: -1,
            y: 0,
            right: 1,
            bottom: 1,
        };
        let image = Frame::new(
            bounds,
            Color::Sdr(None),
            Alpha::Straight,
            vec![4, 9, 20, 255, 120, 1, 240, 0],
            0,
        )?;
        let opaque = image.crop(Rect { right: 0, ..bounds })?;
        let output = FileOutput::default();
        for (frame, require_alpha, alpha) in [
            (&image, false, true),
            (&opaque, false, false),
            (&opaque, true, true),
        ] {
            for codec in [Codec::Png, Codec::Jxl, Codec::WebP] {
                if codec == Codec::WebP && require_alpha {
                    assert!(requirements(frame, &output, codec, require_alpha).is_err());
                    continue;
                }
                let encoded = configured(frame, &output, codec, true, require_alpha)?;
                verify_channels(frame, &encoded.bytes, encoded.ext, alpha)?;
                assert!(verify_channels(frame, &encoded.bytes, encoded.ext, !alpha).is_err());
            }
            let high = FileOutput {
                depth: Depth::U16,
                ..Default::default()
            };
            for codec in [Codec::Png, Codec::Jxl] {
                configured(frame, &high, codec, true, require_alpha)?;
            }
        }
        assert!(requirements(&opaque, &output, Codec::Jpeg, true).is_err());
        let half = Frame::new(
            opaque.bounds,
            Color::ScRgb,
            Alpha::Associated,
            [0xc000u16, 0x3c00, 0x4400, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
            1,
        )?;
        for require_alpha in [false, true] {
            for codec in [Codec::Jxl, Codec::Exr] {
                let encoded = configured(&half, &output, codec, true, require_alpha)?;
                verify_channels(&half, &encoded.bytes, encoded.ext, require_alpha)?;
            }
        }
        Ok(())
    }
    #[test]
    fn configured_encoders_preserve_depth_and_check_decodable_lossy_outputs() -> Result<()> {
        let _apt = crate::capture::Apartment::new()?;
        let bounds = Rect {
            x: 0,
            y: 0,
            right: 8,
            bottom: 4,
        };
        let f = Frame::new(
            bounds,
            Color::Sdr(None),
            Alpha::Opaque,
            (0..32).flat_map(|i| [i * 4, 230 - i, i * 7, 255]).collect(),
            0,
        )?;
        let mut output = FileOutput::default();
        output.encoder.jxl_effort = 10;
        configured(&f, &output, Codec::Jxl, true, false)?;
        output.encoder.jxl_effort = 11;
        for codec in [Codec::Png, Codec::Jxl] {
            output.depth = Depth::U16;
            let encoded = configured(&f, &output, codec, true, false)?;
            assert!(!encoded.bytes.is_empty());
        }
        output.depth = Depth::Source;
        output.encoder.webp_lossless = false;
        output.encoder.jxl_lossless = false;
        assert!(output.validate().is_err());
        output.encoder.jxl_effort = 10;
        output.validate()?;
        for codec in [Codec::Jpeg, Codec::WebP, Codec::Jxl] {
            assert_eq!(
                requirements(&f, &output, codec, false)?,
                [Loss::Compression]
            );
            let encoded = configured(&f, &output, codec, true, false)?;
            assert!(!encoded.bytes.is_empty());
        }
        Ok(())
    }
    #[test]
    fn mixed_preview_preserves_positions_alpha_and_extended_light() -> Result<()> {
        let a = Frame::new(
            Rect {
                x: -2,
                y: 1,
                right: -1,
                bottom: 2,
            },
            Color::Sdr(None),
            Alpha::Associated,
            vec![32, 0, 0, 128],
            0,
        )?;
        let hdr = Frame::new(
            Rect {
                x: 0,
                y: 0,
                right: 1,
                bottom: 1,
            },
            Color::ScRgb,
            Alpha::Opaque,
            [0x4000u16, 0x3c00, 0u16, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
            0,
        )?;
        let sources = [a, hdr];
        let losses = clipboard_losses(&sources)?;
        assert!(
            losses.contains(&Loss::Alpha)
                && losses.contains(&Loss::ToneMap)
                && losses.contains(&Loss::Depth)
        );
        let out = clipboard_frame(&sources)?;
        assert_eq!(
            out.bounds,
            Rect {
                x: -2,
                y: 0,
                right: 1,
                bottom: 2
            }
        );
        assert_eq!(&out.pixels[12..16], &[64, 0, 0, 128]);
        assert_eq!(&out.pixels[0..8], &[0; 8]);
        assert_eq!(out.pixels[8], 0);
        assert!(out.pixels[10] > out.pixels[9]);
        assert_eq!(sources[0].pixels[0], 32);
        Ok(())
    }
    #[test]
    fn malformed_icc_cannot_become_a_relabelled_srgb_preview() -> Result<()> {
        let _apt = crate::capture::Apartment::new()?;
        let f = Frame::new(
            Rect {
                x: 0,
                y: 0,
                right: 1,
                bottom: 1,
            },
            Color::Sdr(Some(vec![3, 1, 4, 1].into())),
            Alpha::Opaque,
            vec![17, 20, 30, 255],
            0,
        )?;
        assert_eq!(clipboard_losses(std::slice::from_ref(&f))?, [Loss::Color]);
        assert!(clipboard_frame(&[f]).is_err());
        Ok(())
    }
    #[test]
    fn windows_srgb_icc_preserves_alpha_in_the_paste_preview() -> Result<()> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::UI::ColorSystem::{GetStandardColorSpaceProfileW, LCS_sRGB};
        let _apt = crate::capture::Apartment::new()?;
        let mut path = vec![0u16; 32768];
        let mut size = (path.len() * 2) as u32;
        ensure!(
            unsafe {
                GetStandardColorSpaceProfileW(
                    ptr::null(),
                    LCS_sRGB as _,
                    path.as_mut_ptr(),
                    &mut size,
                )
            } != 0,
            "Cannot locate the Windows sRGB profile"
        );
        path.truncate(path.iter().position(|n| *n == 0).unwrap_or(path.len()));
        let profile = std::fs::read(std::ffi::OsString::from_wide(&path))?;
        let src = [0, 85, 170, 0, 32, 75, 167, 128, 255, 255, 255, 255];
        let f = Frame::new(
            Rect {
                x: 0,
                y: 0,
                right: 3,
                bottom: 1,
            },
            Color::Sdr(Some(profile.into())),
            Alpha::Straight,
            src.to_vec(),
            0,
        )?;
        let opaque = f.crop(Rect { x: 2, ..f.bounds })?;
        configured(&opaque, &FileOutput::default(), Codec::Jpeg, true, false)?;
        let preview = clipboard_frame(&[f])?;
        for (pixel, expected) in preview
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(src.as_chunks::<4>().0)
        {
            assert_eq!(pixel[3], expected[3]);
            assert!(
                pixel[..3]
                    .iter()
                    .zip(&expected[..3])
                    .all(|(a, b)| a.abs_diff(*b) <= 2)
            );
        }
        Ok(())
    }
    #[test]
    fn converted_matte_and_sixteen_bit_unassociation_follow_output_precision() -> Result<()> {
        let r = Rect {
            x: 0,
            y: 0,
            right: 2,
            bottom: 1,
        };
        let hdr = Frame::new(
            r,
            Color::ScRgb,
            Alpha::Straight,
            [0x7e00u16, 0x4000, 0, 0, 0x4000, 0x3c00, 0, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
            0,
        )?;
        let output = FileOutput {
            depth: Depth::U8,
            alpha: AlphaMode::White,
            ..Default::default()
        };
        let encoded = configured(&hdr, &output, Codec::Png, true, false)?;
        let mut reader = png::Decoder::new(Cursor::new(&encoded.bytes)).read_info()?;
        let mut rgb = [0; 6];
        assert_eq!(reader.next_frame(&mut rgb)?.color_type, png::ColorType::Rgb);
        assert_eq!(
            rgb[..3],
            [255; 3],
            "the chosen white matte is already in output space"
        );
        let src = Frame::new(
            r,
            Color::Sdr(None),
            Alpha::Associated,
            vec![1, 4, 7, 8, 0, 0, 0, 0],
            0,
        )?;
        let output = FileOutput {
            depth: Depth::U16,
            alpha: AlphaMode::Straight,
            ..Default::default()
        };
        let encoded = configured(&src, &output, Codec::Png, true, false)?;
        let mut reader = png::Decoder::new(Cursor::new(&encoded.bytes)).read_info()?;
        let mut rgba16 = [0; 16];
        reader.next_frame(&mut rgba16)?;
        assert_eq!(
            u16::from_be_bytes([rgba16[4], rgba16[5]]),
            8192,
            "1/8 at 16-bit precision"
        );
        Ok(())
    }
    #[test]
    fn webp_and_png_preserve_hidden_rgb_and_icc() {
        for profile in [
            None,
            Some(std::sync::Arc::from(&b"test profile payload"[..])),
        ] {
            let f = Frame::new(
                Rect {
                    x: 0,
                    y: 0,
                    right: 4,
                    bottom: 1,
                },
                Color::Sdr(profile),
                Alpha::Straight,
                vec![
                    12, 34, 56, 0, 88, 99, 110, 1, 120, 44, 2, 127, 252, 1, 254, 255,
                ],
                0,
            )
            .unwrap();
            let preferred = encode(&f).unwrap();
            assert_eq!(preferred.ext, "webp");
            verify(&f, &preferred.bytes, "webp").unwrap();
            verify(&f, &png(&f, f.alpha != Alpha::Opaque).unwrap(), "png").unwrap();
        }
    }
    #[test]
    fn exact_jxl_across_all_finite_half_values_and_both_alpha_modes() {
        let vals: Vec<_> = (0u16..=65535).filter(|v| v & 0x7c00 != 0x7c00).collect();
        let alpha = [0, 1, 0x3400, 0x3800, 0x3bff, 0x3c00];
        let src: Vec<_> = (0..vals.len())
            .flat_map(|i| {
                [
                    vals[i],
                    vals[(i + 73) % vals.len()],
                    vals[(i + 146) % vals.len()],
                    alpha[i % 6],
                ]
            })
            .flat_map(u16::to_le_bytes)
            .collect();
        for mode in [Alpha::Straight, Alpha::Associated] {
            let f = Frame::new(
                Rect {
                    x: -128,
                    y: 40,
                    right: 128,
                    bottom: 288,
                },
                Color::ScRgb,
                mode,
                src.clone(),
                0,
            )
            .unwrap();
            let e = encode(&f).unwrap();
            assert_eq!(e.ext, "jxl");
            verify(&f, &e.bytes, e.ext).unwrap();
        }
    }
    #[test]
    fn associated_sdr_uses_jxl_and_nonfinite_half_uses_exact_exr() {
        let r = Rect {
            x: 0,
            y: 0,
            right: 1,
            bottom: 1,
        };
        let f = Frame::new(r, Color::Sdr(None), Alpha::Associated, vec![3, 1, 0, 4], 0).unwrap();
        let e = encode(&f).unwrap();
        assert_eq!(e.ext, "jxl");
        verify(&f, &e.bytes, e.ext).unwrap();
        let f = Frame::new(
            r,
            Color::ScRgb,
            Alpha::Associated,
            [0x7e23u16, 0xfc00, 0x8000, 0x3800]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
            0,
        )
        .unwrap();
        assert!(encode(&f).is_err());
        let e = crate::openexr::encode(&f).unwrap();
        verify(&f, &e.bytes, e.ext).unwrap();
    }
}
