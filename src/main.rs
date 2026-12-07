// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg_attr(not(test), windows_subsystem = "windows")]
mf2::include_generated!();
mod about;
mod capture;
mod changelog;
#[cfg(test)]
mod clipboard_tests;
mod codec;
mod desktop;
mod filename;
mod frame;
mod i18n;
mod openexr;
mod output;
mod output_types;
mod overlay;
mod preferences;
mod preview;
mod render;
mod settings;
mod theme;
mod typography;
mod updates;
#[cfg(test)]
mod windows_tests;
mod winui;
mod worker;

use anyhow::{Context, Result, bail, ensure};
use frame::{Frame, Multi, Rect};
use settings::Settings;
use std::{ffi::OsString, path::PathBuf, sync::OnceLock, time::Instant};
use windows_sys::Win32::{
    System::Console::{ATTACH_PARENT_PROCESS, AttachConsole},
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

pub(crate) fn localized_error(error: &anyhow::Error) -> String {
    error
        .chain()
        .map(|cause| i18n::tr(&cause.to_string()))
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn trace(event: &str) {
    static START: OnceLock<Instant> = OnceLock::new();
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var_os("ZEUXIS_TRACE").is_some()) {
        eprintln!(
            "{} us {event}",
            START.get_or_init(Instant::now).elapsed().as_micros()
        )
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Choose,
    Screen,
    All,
    Window,
    Area,
}
impl Action {
    const LIST: [Self; 5] = [
        Self::Choose,
        Self::Screen,
        Self::All,
        Self::Window,
        Self::Area,
    ];
    const NAMES: [&str; 5] = ["choose", "screen", "all", "window", "area"];
    const LABELS: [&str; 5] = [
        "Choose capture",
        "Screen under pointer",
        "All screens",
        "Foreground window",
        "Select area",
    ];
}
fn arranged(
    frames: &[Frame],
    r: Rect,
    settings: &mut Settings,
    dialogs: bool,
) -> Result<Vec<Frame>> {
    match frame::arrange(frames, r, settings.multi) {
        Err(e) if settings.multi == Multi::AlwaysOne && dialogs => {
            if winui::choose(
                "Cannot combine these displays losslessly",
                &localized_error(&e),
                &[
                    (100, "Use Combine when exact and save"),
                    (2, "Cancel saving"),
                ],
            )? != 100
            {
                return Ok(Vec::new());
            }
            let current = Settings::update(|s| {
                s.multi = Multi::CombineWhenExact;
                Ok(())
            })?;
            settings.multi = current.multi;
            frame::arrange(frames, r, settings.multi)
        }
        out => out,
    }
}
#[derive(Default)]
struct JobOptions {
    profile: Option<String>,
    folder: Option<PathBuf>,
    verify: bool,
    dialogs: bool,
}
fn execute(
    action: Action,
    mut settings: Settings,
    foreground: isize,
    options: JobOptions,
) -> Result<()> {
    trace("capture requested");
    use settings::Task;
    let JobOptions {
        profile,
        folder,
        verify,
        dialogs,
    } = options;
    i18n::set_language(settings.language);
    let profile = settings
        .profile(
            profile
                .as_deref()
                .unwrap_or(&settings.bindings[action as usize]),
        )?
        .clone();
    if let Some(path) = folder {
        settings.folder = std::path::absolute(path)?;
    } else if !profile.destination.is_empty() {
        settings.folder = settings
            .destinations
            .iter()
            .find(|d| d.name == profile.destination)
            .context("Unknown destination")?
            .folder
            .clone();
    }
    let mut cursor = false;
    for task in &profile.tasks {
        match task {
            Task::Delay => std::thread::sleep(std::time::Duration::from_millis(u64::from(
                profile.delay_ms,
            ))),
            Task::Cursor => cursor = profile.include_cursor,
            _ => break,
        }
    }
    let _apt = capture::Apartment::new()?;
    let mut names = filename::CaptureName::new(
        Action::NAMES[action as usize],
        settings.time_separator,
        &settings.filename,
    );
    let framing = settings.window_framing;
    let frames = if action == Action::Window && framing != settings::WindowFraming::VisibleDesktop {
        names.identify_window(foreground);
        vec![capture::capture_window(foreground, cursor, framing)?]
    } else {
        loop {
            let monitors = capture::monitors()?;
            names.monitors = monitors
                .iter()
                .map(|m| (m.bounds, m.name.clone()))
                .collect();
            if action == Action::Window {
                names.identify_window(foreground);
                let geometry = capture::visible_window(foreground)?;
                let intersecting: Vec<_> = monitors
                    .iter()
                    .filter(|m| geometry.visible.intersection(m.bounds).is_some())
                    .cloned()
                    .collect();
                let frozen = capture::freeze(&intersecting, cursor)?;
                if capture::monitors()? != monitors {
                    continue;
                }
                ensure!(
                    capture::visible_window(foreground)? == geometry,
                    "Window moved or resized during capture. Try again."
                );
                break arranged(
                    &frozen,
                    geometry.displayed_bounds(&frozen)?,
                    &mut settings,
                    dialogs,
                )?;
            }
            let p = capture::pointer()?;
            let current = monitors
                .iter()
                .find(|m| m.bounds.contains(p.x, p.y))
                .context("Cursor outside desktop")?;
            if action == Action::Screen {
                let frame = capture::capture_monitor(current, cursor);
                if capture::monitors()? != monitors {
                    continue;
                }
                break vec![frame?];
            }
            ensure!(
                action != Action::All || settings.multi != Multi::Disabled,
                "Multi-screen captures are disabled in Settings"
            );
            let targets = if action == Action::Choose {
                overlay::windows()
            } else {
                Vec::new()
            };
            let frozen = capture::freeze(&monitors, cursor);
            if capture::monitors()? != monitors {
                continue;
            }
            let frozen = frozen?;
            let r = if action == Action::All {
                monitors
                    .iter()
                    .map(|m| m.bounds)
                    .reduce(Rect::union)
                    .context("No displays")?
            } else {
                match overlay::select(
                    &monitors,
                    &frozen,
                    &targets,
                    action == Action::Area,
                    settings.multi,
                    &settings,
                )? {
                    overlay::Selection::Cancel => return Ok(()),
                    overlay::Selection::Restart => continue,
                    overlay::Selection::Window(w) => {
                        let mut pid = 0;
                        unsafe { GetWindowThreadProcessId(w.id as _, &mut pid) };
                        ensure!(
                            pid != 0 && pid == w.pid,
                            "Selected window closed during selection"
                        );
                        names.mode = "window".into();
                        names.identify_window(w.id);
                        if framing == settings::WindowFraming::VisibleDesktop {
                            w.geometry.displayed_bounds(&frozen)?
                        } else {
                            break vec![capture::capture_window(w.id, cursor, framing)?];
                        }
                    }
                    overlay::Selection::Region(r, chosen) => {
                        names.mode = Action::NAMES[chosen as usize].into();
                        r
                    }
                }
            };
            if capture::monitors()? != monitors {
                continue;
            }
            break arranged(&frozen, r, &mut settings, dialogs)?;
        }
    };
    if !frames.is_empty() {
        trace("capture ready");
        if profile.tasks.contains(&Task::Deliver)
            || (profile.tasks.contains(&Task::Encode)
                && profile.preset == settings::Preset::Custom
                && profile
                    .outputs
                    .iter()
                    .any(|o| o.target == settings::OutputTarget::EncodedClipboard))
        {
            names.reserve_counter(&settings.filename)?;
        }
        output::save_job(frames, &mut settings, &profile, &names, verify, dialogs)?;
    }
    Ok(())
}
fn help() -> String {
    format!(
        "zeuxis [tray | settings | displays]\nzeuxis capture <choose|screen|all|window|area> [--profile NAME] [--output DIRECTORY] [--verify] [--no-dialog]\n\n{}",
        i18n::tr(
            "With no arguments Zeuxis opens the tray. Use --verify to check the saved output."
        )
    )
}
fn run(args: &[OsString]) -> Result<()> {
    trace("process entry");
    let arg = args.first().and_then(|v| v.to_str()).unwrap_or("tray");
    match arg {
        "tray" | "settings" if args.len() <= 1 => desktop::run(arg == "settings"),
        "capture-worker" if args.len() == 1 => worker::serve(),
        "saved-preview" if args.len() == 2 => preview::run(args[1].as_ref()),
        "--help" | "-h" => {
            i18n::set_language(Settings::load()?.language);
            println!("{}", help());
            Ok(())
        }
        "displays" => {
            i18n::set_language(Settings::load()?.language);
            for m in capture::monitors()? {
                let format = i18n::tr(if m.color == frame::Color::ScRgb {
                    "FP16 scRGB (advanced color or uncertain precision)"
                } else {
                    "8-bit SDR"
                });
                println!(
                    "{}",
                    i18n::display_info(
                        &m.name,
                        m.bounds,
                        &capture::signal(&m).unwrap_or_else(|e| localized_error(&e)),
                        &format,
                        m.color.profile().len()
                    )
                )
            }
            Ok(())
        }
        "capture" => {
            let settings = Settings::load()?;
            i18n::set_language(settings.language);
            let mode = args.get(1).and_then(|m| m.to_str()).with_context(help)?;
            let action = Action::LIST[Action::NAMES
                .iter()
                .position(|&s| s == mode)
                .with_context(help)?];
            let foreground = unsafe { GetForegroundWindow() } as isize;
            let mut options = JobOptions {
                dialogs: true,
                ..Default::default()
            };
            let mut rest = args[2..].iter();
            while let Some(s) = rest.next() {
                match s.to_str() {
                    Some("--output") => {
                        options.folder = Some(PathBuf::from(
                            rest.next()
                                .context(i18n::tr("--output needs a directory"))?,
                        ))
                    }
                    Some("--profile") => {
                        options.profile = Some(
                            rest.next()
                                .and_then(|v| v.to_str())
                                .context(i18n::tr("--profile needs a workflow name"))?
                                .to_owned(),
                        )
                    }
                    Some("--verify") => options.verify = true,
                    Some("--no-dialog") => options.dialogs = false,
                    _ => bail!("{}", help()),
                }
            }
            execute(action, settings, foreground, options)
        }
        _ => bail!("{}", help()),
    }
}
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    unsafe {
        if !args.is_empty() && args[0] != "capture-worker" && args[0] != "saved-preview" {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // Keep the process MTA alive until capture callbacks and the UI workers have exited.
    let result = zeuxis_distribution::enter_runtime().and_then(|_runtime| {
        capture::Apartment::new().and_then(|_apartment| {
            let result = run(&args);
            capture::release_resources();
            result
        })
    });
    if let Err(e) = result {
        let diagnostic = localized_error(&e);
        eprintln!("{diagnostic}");
        if !args.iter().any(|a| a == "--no-dialog")
            && args.first().is_none_or(|a| a != "saved-preview")
        {
            winui::error(&diagnostic)
        }
        std::process::exit(1)
    }
}
