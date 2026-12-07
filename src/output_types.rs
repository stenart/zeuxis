// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

macro_rules! choice {
    ($name:ident, $first:ident $(, $next:ident)*) => {
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
        pub enum $name { #[default] $first, $($next),* }
    };
}
choice!(Codec, WebP, Jxl, Png, Exr, Jpeg);
choice!(OutputTarget, File, EncodedClipboard);
choice!(Depth, Source, U8, U16, F16);
choice!(ColorMode, Source, Srgb);
choice!(AlphaMode, Source, Straight, Black, White);
choice!(PngCompression, Default, Fast, Best);
choice!(PngFilter, Paeth, None, Sub, Up, Average);
choice!(ExrCompression, Zip, None, Rle, Piz);
choice!(Subsampling, S420, S422, S444);
choice!(Loss, ToneMap, Depth, Color, Alpha, Compression);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderOptions {
    pub webp_lossless: bool,
    pub webp_quality: u8,
    pub webp_effort: u8,
    pub jxl_lossless: bool,
    pub jxl_distance: f32,
    pub jxl_effort: u8,
    pub png_compression: PngCompression,
    pub png_filter: PngFilter,
    pub exr_compression: ExrCompression,
    pub jpeg_quality: u8,
    pub jpeg_subsampling: Subsampling,
}
impl EncoderOptions {
    pub fn valid_jxl_effort(&self) -> bool {
        (1..=if self.jxl_lossless { 11 } else { 10 }).contains(&self.jxl_effort)
    }
}
impl Default for EncoderOptions {
    fn default() -> Self {
        Self {
            webp_lossless: true,
            webp_quality: 75,
            webp_effort: 3,
            jxl_lossless: true,
            jxl_distance: 1.0,
            jxl_effort: 3,
            png_compression: Default::default(),
            png_filter: Default::default(),
            exr_compression: Default::default(),
            jpeg_quality: 90,
            jpeg_subsampling: Default::default(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileOutput {
    pub name: String,
    pub target: OutputTarget,
    pub chain: Vec<Codec>,
    pub depth: Depth,
    pub color: ColorMode,
    pub alpha: AlphaMode,
    pub encoder: EncoderOptions,
    pub allowed: Vec<Loss>,
}
impl Default for FileOutput {
    fn default() -> Self {
        Self {
            name: "Original".into(),
            target: OutputTarget::File,
            chain: vec![Codec::WebP, Codec::Jxl, Codec::Png, Codec::Exr],
            depth: Depth::Source,
            color: ColorMode::Source,
            alpha: AlphaMode::Source,
            encoder: Default::default(),
            allowed: Vec::new(),
        }
    }
}
impl FileOutput {
    pub fn validate(&self) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "An output needs a name");
        ensure!(!self.chain.is_empty(), "Choose at least one encoder");
        ensure!(
            self.chain
                .iter()
                .any(|codec| codec.accepts(self.depth, self.color)),
            "No encoder in this chain supports the selected depth and color space"
        );
        let codecs = self.chain.iter().collect::<std::collections::HashSet<_>>();
        ensure!(
            codecs.len() == self.chain.len(),
            "An encoder appears twice in the same chain"
        );
        let e = &self.encoder;
        ensure!(
            e.webp_quality <= 100 && e.webp_effort <= 6,
            "WebP quality must be 0–100 and effort 0–6"
        );
        ensure!(
            (0.01..=25.0).contains(&e.jxl_distance) && e.valid_jxl_effort(),
            "JPEG XL distance must be 0.01–25 and effort 1–11 for lossless or 1–10 for lossy"
        );
        ensure!(e.jpeg_quality <= 100, "JPEG quality must be 0–100");
        Ok(())
    }
}

impl Codec {
    pub fn accepts(self, depth: Depth, color: ColorMode) -> bool {
        if color == ColorMode::Srgb && (self == Self::Exr || depth == Depth::F16) {
            return false;
        }
        match depth {
            Depth::Source => true,
            Depth::U8 => self != Self::Exr,
            Depth::U16 => matches!(self, Self::Jxl | Self::Png),
            Depth::F16 => matches!(self, Self::Jxl | Self::Exr),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_encoder_settings_need_one_possible_candidate() {
        let mut output = FileOutput {
            chain: vec![Codec::Jpeg],
            depth: Depth::F16,
            ..Default::default()
        };
        assert!(output.validate().is_err());
        output.chain.push(Codec::Jxl);
        assert!(output.validate().is_ok());
        output.color = ColorMode::Srgb;
        assert!(output.validate().is_err());
        output.depth = Depth::Source;
        assert!(output.validate().is_ok());
        output.chain = vec![Codec::Exr];
        assert!(output.validate().is_err());
    }
}
