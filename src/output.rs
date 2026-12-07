// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{
    codec,
    filename::CaptureName,
    frame::{Color, Frame},
    i18n::tr,
    output_types::*,
    settings::{Preset, Profile, Settings, Task, Transparency, wide},
    winui,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    UI::{
        Shell::ShellExecuteW,
        WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, SW_SHOWNORMAL},
    },
};
#[path = "clipboard.rs"]
mod clipboard;
#[path = "destination.rs"]
mod destination;

use crate::winui::choose;
fn describe(loss: Loss) -> String {
    match loss {
        Loss::ToneMap => tr("HDR to SDR tone mapping"),
        Loss::Depth => tr("Sample depth reduction"),
        Loss::Color => tr("Color profile conversion"),
        Loss::Alpha => tr("Transparency or alpha association changes"),
        Loss::Compression => tr("Lossy compression"),
    }
}
enum Consent {
    Once,
    Remember,
    Skip,
}
fn consent(name: &str, losses: &[Loss], allowed: &[Loss], dialogs: bool) -> Result<Consent> {
    let needed = losses
        .iter()
        .filter(|v| !allowed.contains(v))
        .map(|v| describe(*v))
        .collect::<Vec<_>>();
    if needed.is_empty() {
        return Ok(Consent::Once);
    }
    let body = format!("{name}\n{}", needed.join("\n"));
    ensure!(
        dialogs,
        "{}\n{body}",
        tr("Output requires permission to change fidelity")
    );
    Ok(
        match choose(
            "Output requires permission to change fidelity",
            &body,
            &[
                (100, "Allow once"),
                (101, "Always allow these changes for this output"),
                (2, "Skip this output"),
            ],
        )? {
            100 => Consent::Once,
            101 => Consent::Remember,
            _ => Consent::Skip,
        },
    )
}
fn allow_all(allowed: &mut Vec<Loss>, new: &[Loss]) {
    for v in new {
        if !allowed.contains(v) {
            allowed.push(*v);
        }
    }
}
fn remember(profile: &Profile, output: Option<&FileOutput>, losses: &[Loss]) -> Result<()> {
    Settings::update(|s| {
        let p = s
            .profiles
            .iter_mut()
            .find(|p| p.name == profile.name)
            .context("The active workflow no longer exists")?;
        if let Some(snapshot) = output {
            let current = p
                .outputs
                .iter_mut()
                .find(|o| o.name == snapshot.name)
                .context("The output no longer exists")?;
            let mut definition = current.clone();
            definition.allowed.clone_from(&snapshot.allowed);
            ensure!(&definition == snapshot, "The output changed during capture");
            allow_all(&mut current.allowed, losses);
        } else {
            allow_all(&mut p.clipboard_losses, losses);
        }
        Ok(())
    })?;
    Ok(())
}
struct Artifact {
    frame: usize,
    alpha: AlphaMode,
    file: codec::Encoded,
    verification: &'static str,
}
fn generate(
    frames: &[Frame],
    settings: &mut Settings,
    profile: &Profile,
    output: &FileOutput,
    check: bool,
    dialogs: bool,
) -> Result<Vec<Artifact>> {
    let mut files = Vec::new();
    let mut allowed = output.allowed.clone();
    let require_alpha = settings.transparency == Transparency::On;
    for (index, f) in frames.iter().enumerate() {
        let mut errors = Vec::new();
        let mut result = None;
        for &codec in &output.chain {
            let losses = match codec::requirements(f, output, codec, require_alpha) {
                Ok(v) => v,
                Err(e) => {
                    errors.push(format!("{codec:?}: {}", crate::localized_error(&e)));
                    continue;
                }
            };
            if codec == Codec::Exr && profile.preset != Preset::Custom && !settings.exr {
                ensure!(dialogs, "{}", tr("OpenEXR fallback requires opt-in"));
                if choose(
                    "This capture needs OpenEXR",
                    &errors.join("\n"),
                    &[
                        (100, "Enable OpenEXR fallback and save"),
                        (2, "Cancel saving"),
                    ],
                )? != 100
                {
                    return Ok(Vec::new());
                }
                Settings::update(|s| {
                    s.exr = true;
                    Ok(())
                })?;
                settings.exr = true;
            }
            match consent(&output.name, &losses, &allowed, dialogs)? {
                Consent::Skip => return Ok(Vec::new()),
                Consent::Remember => remember(profile, Some(output), &losses)?,
                Consent::Once => (),
            }
            allow_all(&mut allowed, &losses);
            match codec::configured(f, output, codec, check, require_alpha) {
                Ok(file) => {
                    let verification = if losses.contains(&Loss::Compression) {
                        "Verified decodable lossy output"
                    } else if !losses.is_empty() || output.depth == Depth::U16 {
                        "Verified converted samples"
                    } else {
                        "Verified"
                    };
                    result = Some((file, verification));
                    break;
                }
                Err(e) => errors.push(format!("{codec:?}: {}", crate::localized_error(&e))),
            }
        }
        let (file, verification) =
            result.with_context(|| format!("{}\n{}", output.name, errors.join("\n")))?;
        files.push(Artifact {
            frame: index,
            alpha: output.alpha,
            file,
            verification,
        });
    }
    Ok(files)
}

#[cfg(test)]
pub(crate) fn publish_clipboard_image(frame: &Frame) -> Result<()> {
    let mut clip = clipboard::Contents::new();
    clip.image(frame.clone(), Transparency::Auto)?;
    clip.publish()
}
pub(crate) fn launch(path: &Path) -> Result<()> {
    let r = unsafe {
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(r as isize > 32, "Windows could not open {}", path.display());
    Ok(())
}
struct Delivery<'a> {
    frames: &'a [Frame],
    names: &'a CaptureName,
    template: &'a str,
    dialogs: bool,
    check: bool,
}
fn verify_published(
    store: &dyn destination::Store,
    receipt: &destination::Receipt,
    expected: &[u8],
    dialogs: bool,
) -> Result<()> {
    loop {
        match store.read(receipt) {
            Ok(bytes) => {
                ensure!(
                    bytes == expected,
                    "{} {}",
                    tr("Published file differs from verified data"),
                    receipt
                );
                return Ok(());
            }
            Err(e) if dialogs => {
                if choose(
                    "Could not verify saved output",
                    &format!("{receipt}\n{e}"),
                    &[(100, "Retry"), (2, "Cancel")],
                )? != 100
                {
                    return Err(e).with_context(|| receipt.to_string());
                }
            }
            Err(e) => return Err(e).with_context(|| receipt.to_string()),
        }
    }
}
impl Delivery<'_> {
    fn deliver(
        &self,
        mut store: Box<dyn destination::Store>,
        files: &[Artifact],
        receipts: &mut Vec<destination::Receipt>,
    ) -> Result<bool> {
        if files.is_empty() {
            return Ok(false);
        }
        for artifact in files.iter().skip(receipts.len()) {
            let f = &self.frames[artifact.frame];
            let name = |collision| {
                self.names
                    .path(
                        self.template,
                        f,
                        artifact.frame,
                        self.frames.len(),
                        artifact.file.ext,
                        collision,
                    )
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
            };
            loop {
                match store.publish(&artifact.file.bytes, &name) {
                    Ok(receipt) => {
                        receipts.push(receipt);
                        let receipt = receipts.last().expect("just published");
                        if self.check {
                            // The encoder decoded and checked the bytes before delivery.
                            // Comparing the published file verifies precisely those bytes.
                            verify_published(&*store, receipt, &artifact.file.bytes, self.dialogs)?;
                        }
                        println!(
                            "{}{}",
                            if self.check {
                                format!("{} ", tr(artifact.verification))
                            } else {
                                String::new()
                            },
                            receipt
                        );
                        break;
                    }
                    Err(e) if self.dialogs => {
                        let body = format!("{} / {}\n{e:#}", store.label(), name(0)?);
                        match choose(
                            "Could not save the screenshot",
                            &body,
                            &[
                                (100, "Retry"),
                                (101, "Choose another folder"),
                                (2, "Cancel saving"),
                            ],
                        )? {
                            100 => (),
                            101 => {
                                if let Some(dir) = winui::folder(null_mut()) {
                                    store = destination::local(dir)?;
                                }
                            }
                            _ => return Ok(false),
                        }
                    }
                    Err(e) => {
                        return Err(e).with_context(|| {
                            format!("{} / {}", store.label(), name(0).unwrap_or_default())
                        });
                    }
                }
            }
        }
        Ok(true)
    }
}

pub fn save_job(
    mut frames: Vec<Frame>,
    settings: &mut Settings,
    profile: &Profile,
    names: &CaptureName,
    verify: bool,
    dialogs: bool,
) -> Result<Vec<PathBuf>> {
    ensure!(!frames.is_empty(), "No captured frames to save");
    if settings.transparency == Transparency::Off {
        for frame in &mut frames {
            frame.flatten_black();
        }
    }
    let mut receipts = Vec::new();
    let mut errors = Vec::new();
    let mut root = std::path::absolute(&settings.folder)?;
    let check = verify || profile.tasks.contains(&Task::Verify);
    let default_output = [FileOutput::default()];
    let outputs = if profile.preset == Preset::Custom {
        profile.outputs.as_slice()
    } else {
        &default_output
    };
    let mut files = Vec::new();
    let mut encoded_clip = Vec::new();
    let mut preview_losses = None;
    for task in &profile.tasks {
        if *task == Task::ClipboardImage {
            preview_losses = Some(codec::clipboard_losses(&frames));
        }
        if *task != Task::Encode {
            continue;
        }
        for output in outputs.iter().filter(|o| {
            o.target == OutputTarget::EncodedClipboard || profile.tasks.contains(&Task::Deliver)
        }) {
            match generate(&frames, settings, profile, output, check, dialogs) {
                Ok(artifacts) if output.target == OutputTarget::EncodedClipboard => {
                    for a in artifacts {
                        let p = match names.path(
                            &settings.filename,
                            &frames[a.frame],
                            a.frame,
                            frames.len(),
                            a.file.ext,
                            0,
                        ) {
                            Ok(path) => path,
                            Err(e) => {
                                errors.push(format!(
                                    "{}: {}",
                                    output.name,
                                    crate::localized_error(&e)
                                ));
                                continue;
                            }
                        };
                        encoded_clip.push((p.to_string_lossy().into_owned(), a.file));
                    }
                }
                Ok(artifacts) => files.extend(artifacts),
                Err(e) => errors.push(format!("{}: {}", output.name, crate::localized_error(&e))),
            }
        }
    }
    let delivery = Delivery {
        frames: &frames,
        names,
        template: &settings.filename,
        dialogs,
        check,
    };
    let mut confirmed = true;
    if profile.tasks.contains(&Task::ConfirmDestination) && !files.is_empty() {
        if !dialogs {
            errors.push(tr("Destination confirmation requires interaction"));
            confirmed = false;
        } else {
            confirmed = match choose(
                "Confirm destination",
                &root.display().to_string(),
                &[
                    (100, "Save here"),
                    (101, "Choose another folder"),
                    (2, "Cancel saving"),
                ],
            )? {
                100 => true,
                101 => winui::folder(null_mut()).map(|dir| root = dir).is_some(),
                _ => false,
            };
        }
    }
    let delivered = if confirmed && profile.tasks.contains(&Task::Deliver) {
        match destination::local(root)
            .and_then(|store| delivery.deliver(store, &files, &mut receipts))
        {
            Ok(done) => done,
            Err(e) => {
                errors.push(crate::localized_error(&e));
                false
            }
        }
    } else {
        false
    };
    let paths = receipts
        .iter()
        .filter_map(|receipt| receipt.local_path.clone())
        .collect::<Vec<_>>();
    // Publish one preview for the first local receipt, outside every retry
    // loop. A subsequent clipboard failure cannot retract a published file.
    if settings.show_save_preview
        && dialogs
        && let Some((path, artifact)) = receipts
            .iter()
            .zip(&files)
            .find_map(|(r, a)| r.local_path.as_deref().map(|p| (p, a)))
        && let Err(error) =
            crate::preview::show(path, &frames[artifact.frame], artifact.alpha, paths.len())
    {
        eprintln!("{}", crate::localized_error(&error));
    }
    let mut clip = clipboard::Contents::new();
    if !encoded_clip.is_empty()
        && let Err(e) = clip.encoded(encoded_clip)
    {
        errors.push(crate::localized_error(&e));
    }
    let mut image_ready = false;
    if let Some(losses) = preview_losses {
        let make_preview = || -> Result<()> {
            let losses = losses?;
            match consent(
                &tr("Clipboard image"),
                &losses,
                &profile.clipboard_losses,
                dialogs,
            )? {
                Consent::Skip => return Ok(()),
                Consent::Remember => remember(profile, None, &losses)?,
                Consent::Once => (),
            }
            clip.image(codec::clipboard_frame(&frames)?, settings.transparency)?;
            image_ready = true;
            Ok(())
        };
        if let Err(e) = make_preview() {
            errors.push(format!(
                "{}: {}",
                tr("Clipboard image"),
                crate::localized_error(&e)
            ));
        }
    }
    let group_refs = frames.len() > 1 && image_ready;
    if delivered && group_refs && !paths.is_empty() {
        clip.files(&paths);
    }
    // Win32 has one clipboard per window station. Publish every selected
    // representation together so bitmap, file and text consumers can coexist.
    let publish = |clip: &clipboard::Contents| -> Result<()> {
        loop {
            match clip.publish() {
                Ok(()) => return Ok(()),
                Err(e) if dialogs => {
                    if choose(
                        "Could not update the clipboard",
                        &e.to_string(),
                        &[(100, "Retry"), (2, "Skip this output")],
                    )? != 100
                    {
                        return Ok(());
                    }
                }
                Err(e) => return Err(e),
            }
        }
    };
    if let Err(e) = publish(&clip) {
        errors.push(format!(
            "{}: {}",
            tr("Clipboard"),
            crate::localized_error(&e)
        ));
    }
    if delivered {
        for task in &profile.tasks {
            let result = match task {
                Task::CopyFiles if !paths.is_empty() => {
                    if !group_refs {
                        clip.files(&paths);
                    }
                    publish(&clip)
                }
                Task::CopyPaths if !paths.is_empty() => {
                    clip.paths(&paths);
                    publish(&clip)
                }
                Task::OpenFile => paths.iter().try_for_each(|p| launch(p)),
                Task::OpenFolder => {
                    let mut seen = std::collections::HashSet::new();
                    paths
                        .iter()
                        .filter_map(|p| p.parent())
                        .filter(|p| seen.insert(*p))
                        .try_for_each(launch)
                }
                Task::Notify => {
                    let summary = format!(
                        "{}\n{}",
                        crate::i18n::saved_count(receipts.len()),
                        receipts
                            .iter()
                            .map(|r| r.to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                    if dialogs && !crate::desktop::notify_saved(receipts.len()) {
                        winui::message(null_mut(), &summary, MB_ICONINFORMATION | MB_OK);
                    } else if !dialogs {
                        println!("{summary}");
                    }
                    Ok(())
                }
                _ => Ok(()),
            };
            if let Err(e) = result {
                errors.push(crate::localized_error(&e));
            }
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(paths)
}

#[cfg(test)]
pub fn save(
    frames: Vec<Frame>,
    settings: &mut Settings,
    verify: bool,
    dialogs: bool,
) -> Result<Vec<PathBuf>> {
    let profile = Profile {
        preset: Preset::Exact,
        tasks: vec![Task::Encode, Task::Deliver],
        ..Default::default()
    };
    let names = CaptureName::new("screen", settings.time_separator, &settings.filename);
    save_job(frames, settings, &profile, &names, verify, dialogs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Alpha, Rect};
    fn frame(w: i32, color: Color, bytes: Vec<u8>) -> Result<Frame> {
        Frame::new(
            Rect {
                x: 0,
                y: 0,
                right: w,
                bottom: 1,
            },
            color,
            Alpha::Opaque,
            bytes,
            0,
        )
    }
    #[test]
    fn save_job_uses_content_transparency_for_each_delivered_image() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("zeuxis-transparency-{}", crate::settings::unique()));
        let mut settings = Settings {
            folder: dir.clone(),
            filename: "window".into(),
            ..Default::default()
        };
        let profile = Profile {
            preset: Preset::Custom,
            outputs: vec![FileOutput {
                chain: vec![Codec::Png],
                ..Default::default()
            }],
            tasks: vec![Task::Encode, Task::Deliver],
            ..Default::default()
        };
        let opaque = frame(1, Color::Sdr(None), vec![4, 5, 6, 255])?;
        let translucent = Frame::new(
            Rect {
                x: 1,
                y: 0,
                right: 2,
                bottom: 1,
            },
            Color::Sdr(None),
            Alpha::Straight,
            vec![40, 100, 200, 128],
            0,
        )?;
        let names = CaptureName::new("all", settings.time_separator, &settings.filename);
        for (policy, opaque_png, translucent_png) in [
            (Transparency::Auto, &[6, 5, 4][..], &[200, 100, 40, 128][..]),
            (
                Transparency::On,
                &[6, 5, 4, 255][..],
                &[200, 100, 40, 128][..],
            ),
            (Transparency::Off, &[6, 5, 4][..], &[100, 50, 20][..]),
        ] {
            settings.transparency = policy;
            let paths = save_job(
                vec![opaque.clone(), translucent.clone()],
                &mut settings,
                &profile,
                &names,
                true,
                false,
            )?;
            assert_eq!(paths.len(), 2);
            for (path, expected) in paths.into_iter().zip([opaque_png, translucent_png]) {
                let file = std::io::BufReader::new(std::fs::File::open(&path)?);
                let mut reader = png::Decoder::new(file).read_info()?;
                let size = reader
                    .output_buffer_size()
                    .context("Capture is too large")?;
                let mut samples = vec![0; size];
                let info = reader.next_frame(&mut samples)?;
                let color = if expected.len() == 4 {
                    png::ColorType::Rgba
                } else {
                    png::ColorType::Rgb
                };
                assert_eq!(info.color_type, color, "{policy:?}");
                assert_eq!(samples, expected, "{policy:?}");
                drop(reader);
                std::fs::remove_file(path)?;
            }
        }
        std::fs::remove_dir(dir)?;
        Ok(())
    }
    #[test]
    fn partial_delivery_resumes_at_first_unpublished_artifact() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("zeuxis-partial-{}", crate::settings::unique()));
        std::fs::create_dir_all(&root)?;
        let blocked = root.join("2");
        std::fs::write(&blocked, b"temporary obstruction")?;
        let frames = [
            frame(1, Color::Sdr(None), vec![0; 4])?,
            frame(2, Color::Sdr(None), vec![0; 8])?,
        ];
        let names = CaptureName::new("all", Default::default(), "{width}/test");
        let delivery = Delivery {
            frames: &frames,
            names: &names,
            template: "{width}/test",
            dialogs: false,
            check: false,
        };
        let artifacts = (0..2)
            .map(|frame| Artifact {
                frame,
                alpha: AlphaMode::Source,
                file: codec::Encoded {
                    ext: "png",
                    bytes: vec![frame as u8],
                },
                verification: "Verified",
            })
            .collect::<Vec<_>>();
        let mut paths = Vec::new();
        assert!(
            delivery
                .deliver(destination::local(root.clone())?, &artifacts, &mut paths)
                .is_err()
        );
        assert_eq!(paths.len(), 1);
        std::fs::remove_file(&blocked)?;
        assert!(delivery.deliver(destination::local(root.clone())?, &artifacts, &mut paths)?);
        assert_eq!(paths.len(), 2);
        assert_eq!(std::fs::read_dir(root.join("1"))?.count(), 1);
        for receipt in paths {
            std::fs::remove_file(receipt.local_path.unwrap())?;
        }
        std::fs::remove_dir(root.join("1"))?;
        std::fs::remove_dir(root.join("2"))?;
        std::fs::remove_dir(root)?;
        Ok(())
    }
    #[test]
    fn no_dialog_keeps_exact_file_when_clipboard_consent_is_missing() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("zeuxis-consent-{}", crate::settings::unique()));
        let mut settings = Settings {
            folder: root.clone(),
            ..Default::default()
        };
        let profile = Profile::default();
        let f = frame(
            1,
            Color::ScRgb,
            [0x4000u16, 0, 0, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
        )?;
        let names = CaptureName::new("screen", settings.time_separator, &settings.filename);
        let error = save_job(
            vec![f.clone()],
            &mut settings,
            &profile,
            &names,
            true,
            false,
        )
        .unwrap_err();
        assert!(error.to_string().contains("Clipboard") || error.to_string().contains("Urklipp"));
        let paths = std::fs::read_dir(&root)?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(paths.len(), 1);
        codec::verify(&f, &std::fs::read(paths[0].path())?, "jxl")?;
        std::fs::remove_file(paths[0].path())?;
        std::fs::remove_dir(root)?;
        Ok(())
    }
    #[test]
    fn concurrent_destinations_never_replace_an_existing_capture() -> Result<()> {
        let root =
            std::env::temp_dir().join(format!("zeuxis-collision-{}", crate::settings::unique()));
        let handles = (0..4)
            .map(|n| {
                let root = root.clone();
                std::thread::spawn(move || {
                    destination::local(root)?.publish(&[n], &|i| Ok(format!("capture-{i}.png")))
                })
            })
            .collect::<Vec<_>>();
        for (n, h) in handles.into_iter().enumerate() {
            let path = h.join().unwrap()?;
            assert_eq!(std::fs::read(path.local_path.unwrap())?, [n as u8]);
        }
        let entries = std::fs::read_dir(&root)?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(entries.len(), 4);
        for p in entries {
            std::fs::remove_file(p.path())?;
        }
        std::fs::remove_dir(root)?;
        Ok(())
    }
    #[test]
    fn destination_verification_can_use_an_object_key_without_a_local_file() -> Result<()> {
        #[derive(Default)]
        struct ObjectStore(std::cell::RefCell<std::collections::BTreeMap<String, Vec<u8>>>);
        impl destination::Store for ObjectStore {
            fn label(&self) -> String {
                "test storage".into()
            }
            fn publish(
                &self,
                bytes: &[u8],
                key: &dyn Fn(u32) -> Result<String>,
            ) -> Result<destination::Receipt> {
                let key = key(0)?;
                self.0.borrow_mut().insert(key.clone(), bytes.to_owned());
                Ok(destination::Receipt {
                    key,
                    local_path: None,
                })
            }
            fn read(&self, r: &destination::Receipt) -> Result<Vec<u8>> {
                self.0
                    .borrow()
                    .get(&r.key)
                    .cloned()
                    .context("Missing test object")
            }
        }
        let f = frame(1, Color::Sdr(None), vec![4, 5, 6, 255])?;
        let fixtures = [Artifact {
            frame: 0,
            alpha: AlphaMode::Source,
            file: codec::encode(&f)?,
            verification: "Verified",
        }];
        let names = CaptureName::new("screen", Default::default(), "folder/capture");
        let delivery = Delivery {
            frames: std::slice::from_ref(&f),
            names: &names,
            template: "folder/capture",
            dialogs: false,
            check: true,
        };
        let mut receipts = Vec::new();
        assert!(delivery.deliver(Box::<ObjectStore>::default(), &fixtures, &mut receipts)?);
        assert_eq!(receipts[0].key, "folder/capture.webp");
        assert!(receipts[0].local_path.is_none());
        Ok(())
    }
    #[test]
    fn exact_and_clipboard_only_profiles_ignore_unused_custom_outputs() -> Result<()> {
        let _apt = crate::capture::Apartment::new()?;
        let dir =
            std::env::temp_dir().join(format!("zeuxis-presets-{}", crate::settings::unique()));
        let mut settings = Settings {
            folder: dir.clone(),
            ..Default::default()
        };
        let mut p = Profile {
            name: "Preset test".into(),
            preset: Preset::Exact,
            tasks: vec![Task::Encode, Task::Deliver],
            outputs: vec![FileOutput {
                name: "Lossy JPEG".into(),
                chain: vec![Codec::Jpeg],
                ..Default::default()
            }],
            ..Default::default()
        };
        let f = frame(1, Color::Sdr(None), vec![17, 92, 34, 255])?;
        let names = CaptureName::new("screen", settings.time_separator, &settings.filename);
        let original = save_job(vec![f.clone()], &mut settings, &p, &names, true, false)?;
        assert_eq!(original[0].extension().unwrap(), "webp");
        codec::verify(&f, &std::fs::read(&original[0])?, "webp")?;
        p.preset = Preset::Custom;
        assert!(save_job(vec![f.clone()], &mut settings, &p, &names, true, false).is_err());
        assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
        p.outputs[0].allowed = vec![Loss::Compression];
        let jpeg = save_job(vec![f], &mut settings, &p, &names, true, false)?;
        assert_eq!(jpeg[0].extension().unwrap(), "jpg");
        for file in original.into_iter().chain(jpeg) {
            std::fs::remove_file(file)?;
        }
        std::fs::remove_dir(&dir)?;
        p.tasks = vec![Task::ClipboardImage];
        let hdr = frame(
            1,
            Color::ScRgb,
            [0x7e23u16, 0, 0, 0x3c00]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
        )?;
        let error = save_job(vec![hdr], &mut settings, &p, &names, true, false).unwrap_err();
        assert!(!error.to_string().contains("Lossy JPEG"));
        assert!(
            !dir.exists(),
            "a clipboard-only capture must not create an output directory"
        );
        Ok(())
    }
}
