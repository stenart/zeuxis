// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use std::ptr::copy_nonoverlapping;
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::{
        DataExchange::*,
        Memory::*,
        Ole::{CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
    },
    UI::Shell::DROPFILES,
};

pub struct Contents {
    formats: Vec<(u32, Vec<u8>)>,
}
fn registered(name: &str) -> Result<u32> {
    let id = unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) };
    ensure!(id != 0, "Could not register clipboard format {name}");
    Ok(id)
}
impl Contents {
    pub fn new() -> Self {
        Self {
            formats: Vec::new(),
        }
    }
    pub fn image(&mut self, mut frame: Frame, transparency: Transparency) -> Result<()> {
        // Arranging separate display outputs for paste can add transparent gaps.
        if transparency == Transparency::Off {
            frame.flatten_black();
        }
        ensure!(
            frame.color == Color::Sdr(None) && frame.alpha != crate::frame::Alpha::Associated,
            "Clipboard preview needs straight sRGB pixels"
        );
        let alpha = transparency.include_alpha(frame.alpha);
        let png = codec::png(&frame, alpha)?;
        let header = BITMAPV5HEADER {
            bV5Size: size_of::<BITMAPV5HEADER>() as _,
            bV5Width: frame.bounds.width().try_into()?,
            bV5Height: -i32::try_from(frame.bounds.height())?,
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5SizeImage: frame.pixels.len().try_into()?,
            bV5RedMask: 0x00ff0000,
            bV5GreenMask: 0x0000ff00,
            bV5BlueMask: 0x000000ff,
            bV5AlphaMask: if alpha { 0xff000000 } else { 0 },
            bV5CSType: 0x73524742,
            bV5Intent: 4,
            ..Default::default()
        };
        let mut dib = unsafe {
            std::slice::from_raw_parts(
                (&header as *const BITMAPV5HEADER).cast::<u8>(),
                size_of::<BITMAPV5HEADER>(),
            )
        }
        .to_vec();
        dib.extend_from_slice(&frame.pixels);
        self.formats.push((registered("PNG")?, png));
        self.formats.push((CF_DIBV5 as u32, dib));
        Ok(())
    }
    pub fn paths(&mut self, paths: &[PathBuf]) {
        let bytes = wide(
            paths
                .iter()
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\r\n"),
        )
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
        self.formats.push((CF_UNICODETEXT as u32, bytes));
    }
    pub fn files(&mut self, paths: &[PathBuf]) {
        let header = DROPFILES {
            pFiles: size_of::<DROPFILES>() as _,
            pt: POINT::default(),
            fNC: 0,
            fWide: 1,
        };
        let mut bytes = unsafe {
            std::slice::from_raw_parts(
                (&header as *const DROPFILES).cast::<u8>(),
                size_of::<DROPFILES>(),
            )
        }
        .to_vec();
        for path in paths {
            bytes.extend(wide(path).into_iter().flat_map(u16::to_le_bytes));
        }
        bytes.extend([0, 0]);
        self.formats.push((CF_HDROP as u32, bytes));
    }
    pub fn encoded(&mut self, mut files: Vec<(String, codec::Encoded)>) -> Result<()> {
        if files.len() == 1 {
            let (_, e) = files.pop().unwrap();
            let mime = match e.ext {
                "webp" => "image/webp",
                "jxl" => "image/jxl",
                "exr" => "image/x-exr",
                "png" => "image/png",
                "jpg" => "image/jpeg",
                _ => bail!("Unknown encoded clipboard format"),
            };
            self.formats.push((registered(mime)?, e.bytes));
        } else if !files.is_empty() {
            // One clipboard format ID can carry one value. A bundle retains all
            // images for cooperating consumers without misidentifying the first.
            let mut bytes = b"ZXC1".to_vec();
            bytes.extend(u32::try_from(files.len())?.to_le_bytes());
            for (name, file) in files {
                bytes.extend(u32::try_from(name.len())?.to_le_bytes());
                bytes.extend(u64::try_from(file.bytes.len())?.to_le_bytes());
                bytes.extend(name.as_bytes());
                bytes.extend(file.bytes);
            }
            self.formats
                .push((registered("Zeuxis.EncodedImages.v1")?, bytes));
        }
        Ok(())
    }
    pub fn publish(&self) -> Result<()> {
        if self.formats.is_empty() {
            return Ok(());
        }
        struct Memory(HGLOBAL);
        impl Drop for Memory {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        GlobalFree(self.0);
                    }
                }
            }
        }
        struct Open;
        impl Drop for Open {
            fn drop(&mut self) {
                unsafe {
                    CloseClipboard();
                }
            }
        }
        let mut staged = Vec::new();
        for (format, bytes) in &self.formats {
            let mut_mem = Memory(unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) });
            ensure!(!mut_mem.0.is_null(), "Clipboard allocation failed");
            let write = unsafe { GlobalLock(mut_mem.0) };
            ensure!(!write.is_null(), "Cannot lock clipboard memory");
            unsafe {
                copy_nonoverlapping(bytes.as_ptr(), write.cast(), bytes.len());
                GlobalUnlock(mut_mem.0);
            }
            staged.push((*format, mut_mem));
        }
        let owner = winui::window("STATIC", "Zeuxis", 0, 0, [0; 4], null_mut())?;
        ensure!(unsafe { OpenClipboard(owner.0) } != 0, "Clipboard is busy");
        let _open = Open;
        ensure!(
            unsafe { EmptyClipboard() } != 0,
            "Windows rejected the clipboard data"
        );
        for (format, mut memory) in staged {
            ensure!(
                !unsafe { SetClipboardData(format, memory.0) }.is_null(),
                "Windows rejected the clipboard data"
            );
            memory.0 = null_mut(); // Ownership now belongs to Windows.
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Alpha, Rect};

    fn assert_clipboard_pixels(
        frame: &Frame,
        policy: Transparency,
        alpha: bool,
        expected_bgra: &[[u8; 4]],
    ) -> Result<()> {
        let mut contents = Contents::new();
        contents.image(frame.clone(), policy)?;
        let bytes = |id| {
            contents
                .formats
                .iter()
                .find(|(format, _)| *format == id)
                .map(|(_, data)| data.as_slice())
                .context("Missing clipboard format")
        };
        let dib = bytes(u32::from(CF_DIBV5))?;
        let (header, pixels) = dib.split_at(size_of::<BITMAPV5HEADER>());
        // The serialized header is not guaranteed to be aligned for a typed read.
        let mask = std::mem::offset_of!(BITMAPV5HEADER, bV5AlphaMask);
        assert_eq!(
            &header[mask..mask + 4],
            &if alpha { 0xff000000u32 } else { 0 }.to_le_bytes()
        );
        assert_eq!(pixels, expected_bgra.as_flattened(), "DIBV5 {policy:?}");

        let mut reader =
            png::Decoder::new(std::io::Cursor::new(bytes(registered("PNG")?)?)).read_info()?;
        let size = reader
            .output_buffer_size()
            .context("Capture is too large")?;
        let mut samples = vec![0; size];
        let info = reader.next_frame(&mut samples)?;
        let expected = expected_bgra
            .iter()
            .flat_map(|&[b, g, r, a]| [r, g, b, a].into_iter().take(if alpha { 4 } else { 3 }))
            .collect::<Vec<_>>();
        assert_eq!(
            info.color_type,
            if alpha {
                png::ColorType::Rgba
            } else {
                png::ColorType::Rgb
            }
        );
        assert_eq!(samples, expected, "PNG {policy:?}");
        Ok(())
    }

    #[test]
    fn clipboard_transparency_accounts_for_pixels_and_display_gaps() -> Result<()> {
        let pixel = |x, bgra: [u8; 4]| {
            Frame::new(
                Rect {
                    x,
                    y: 0,
                    right: x + 1,
                    bottom: 1,
                },
                Color::Sdr(None),
                Alpha::Straight,
                bgra.to_vec(),
                0,
            )
        };
        let first = [4, 5, 6, 255];
        let opaque = pixel(-1, first)?;
        for (policy, alpha) in [
            (Transparency::Auto, false),
            (Transparency::On, true),
            (Transparency::Off, false),
        ] {
            assert_clipboard_pixels(&opaque, policy, alpha, &[first])?;
        }
        let second = [40, 100, 200, 128];
        let preview = codec::clipboard_frame(&[opaque.clone(), pixel(1, second)?])?;
        for policy in [Transparency::Auto, Transparency::On] {
            assert_clipboard_pixels(&preview, policy, true, &[first, [0; 4], second])?;
        }
        assert_clipboard_pixels(
            &preview,
            Transparency::Off,
            false,
            &[first, [0, 0, 0, 255], [20, 50, 100, 255]],
        )?;
        // The layout alone can introduce transparency, even with entirely opaque sources.
        let preview = codec::clipboard_frame(&[opaque, pixel(1, first)?])?;
        assert_clipboard_pixels(&preview, Transparency::Auto, true, &[first, [0; 4], first])
    }
}
