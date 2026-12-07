// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    codec::Encoded,
    frame::{Alpha, Color, Frame},
};
use anyhow::{Result, ensure};
use exr::{meta::attribute::Chromaticities, prelude::*};
use std::io::Cursor;

fn primaries() -> Chromaticities {
    Chromaticities {
        red: Vec2(0.64, 0.33),
        green: Vec2(0.30, 0.60),
        blue: Vec2(0.15, 0.06),
        white: Vec2(0.3127, 0.3290),
    }
}
#[cfg(test)]
pub fn encode(f: &Frame) -> Result<Encoded> {
    encode_with(
        f,
        crate::output_types::ExrCompression::default(),
        f.alpha != Alpha::Opaque,
    )
}
pub fn encode_with(
    f: &Frame,
    compression: crate::output_types::ExrCompression,
    with_alpha: bool,
) -> Result<Encoded> {
    use crate::output_types::ExrCompression;
    ensure!(
        f.color == Color::ScRgb && f.alpha != Alpha::Straight,
        "OpenEXR requires linear RGB and associated or opaque alpha"
    );
    let w = f.bounds.width();
    let sample = |pos: Vec2<usize>| {
        let index = (pos.y() * w + pos.x()) * 8;
        let at = |i: usize| {
            f16::from_bits(u16::from_le_bytes([
                f.pixels[index + i],
                f.pixels[index + i + 1],
            ]))
        };
        (at(0), at(2), at(4), at(6))
    };
    let rgba = SpecificChannels::rgba(sample);
    let (r, g, b, a) = rgba.channels;
    let layer = Layer::new(
        (w, f.bounds.height()),
        LayerAttributes {
            white_luminance: Some(80.0),
            ..Default::default()
        },
        Encoding {
            compression: match compression {
                ExrCompression::Zip => Compression::ZIP16,
                ExrCompression::None => Compression::Uncompressed,
                ExrCompression::Rle => Compression::RLE,
                ExrCompression::Piz => Compression::PIZ,
            },
            ..Encoding::FAST_LOSSLESS
        },
        SpecificChannels {
            channels: (r, g, b, with_alpha.then_some(a)),
            pixels: rgba.pixels,
        },
    );
    let mut image = Image::from_layer(layer);
    image.attributes.chromaticities = Some(primaries());
    let mut buf = Cursor::new(Vec::new());
    image.write().to_buffered(&mut buf)?;
    Ok(Encoded {
        ext: "exr",
        bytes: buf.into_inner(),
    })
}
pub fn verify(f: &Frame, data: &[u8], with_alpha: bool) -> Result<()> {
    let image = read()
        .no_deep_data()
        .largest_resolution_level()
        .rgba_channels(
            |size, _| vec![vec![[0u16; 4]; size.width()]; size.height()],
            |rows, pos, (r, g, b, a): (f16, f16, f16, f16)| {
                rows[pos.y()][pos.x()] = [r.to_bits(), g.to_bits(), b.to_bits(), a.to_bits()]
            },
        )
        .first_valid_layer()
        .all_attributes()
        .from_buffered(Cursor::new(data))?;
    let layer = image.layer_data;
    let (red, green, blue, alpha) = &layer.channel_data.channels;
    // rgba_channels may synthesize an opaque alpha and converts f32/u32
    // channels into our requested f16 pixel representation while reading.
    ensure!(
        layer.size == Vec2(f.bounds.width(), f.bounds.height())
            && [red, green, blue]
                .iter()
                .all(|ch| ch.sample_type == SampleType::F16)
            && alpha.as_ref().map(|ch| ch.sample_type) == with_alpha.then_some(SampleType::F16)
            && image.attributes.chromaticities == Some(primaries())
            && layer.attributes.white_luminance == Some(80.0),
        "OpenEXR metadata mismatch"
    );
    ensure!(
        layer
            .channel_data
            .pixels
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(u16::to_le_bytes)
            .eq(f.pixels.iter().copied()),
        "OpenEXR sample mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Rect;
    #[test]
    fn reject_samples_rounded_by_decoder_and_synthesized_alpha() -> Result<()> {
        let capture = Frame::new(
            Rect {
                x: 0,
                y: 0,
                right: 1,
                bottom: 1,
            },
            Color::ScRgb,
            Alpha::Opaque,
            [0x3c00u16, 0, 0, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
            0,
        )?;
        let attrs = LayerAttributes {
            white_luminance: Some(80.0),
            ..Default::default()
        };
        let mut f32_image = Image::from_layer(Layer::new(
            (1, 1),
            attrs.clone(),
            Encoding::FAST_LOSSLESS,
            SpecificChannels::rgba(|_: Vec2<usize>| (1.0001f32, 0.0f32, 0.0f32, 1.0f32)),
        ));
        f32_image.attributes.chromaticities = Some(primaries());
        let mut buf = Cursor::new(Vec::new());
        f32_image.write().to_buffered(&mut buf)?;
        assert!(verify(&capture, buf.get_ref(), true).is_err());
        let mut rgb_image = Image::from_layer(Layer::new(
            (1, 1),
            attrs,
            Encoding::FAST_LOSSLESS,
            SpecificChannels::rgb(|_: Vec2<usize>| (f16::ONE, f16::ZERO, f16::ZERO)),
        ));
        rgb_image.attributes.chromaticities = Some(primaries());
        let mut buf = Cursor::new(Vec::new());
        rgb_image.write().to_buffered(&mut buf)?;
        assert!(verify(&capture, buf.get_ref(), true).is_err());
        verify(&capture, buf.get_ref(), false)?;
        Ok(())
    }
}
