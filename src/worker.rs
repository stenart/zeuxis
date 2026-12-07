// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{Action, Settings, execute, winui};
use anyhow::{Context, Result, ensure};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Stdio},
    thread,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
pub const DONE: u32 = WM_APP + 4;
pub const EXITED: u32 = WM_APP + 5;
pub const IDLE_TIMER: usize = 1;
pub const KEEP_WARM_MS: u32 = 2500;
const COMPLETE: &str = "zeuxis-worker-complete";

// Anonymous inherited pipes keep capture commands private to this tray/child
// pair. Closing the tray's write end also shuts down an orphaned worker.
pub fn serve() -> Result<()> {
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let (mode, handle) = line.split_once(' ').context("Malformed capture request")?;
        let action = Action::LIST
            .get(mode.parse::<usize>()?)
            .copied()
            .context("Invalid capture action")?;
        let foreground = handle.parse()?;
        if let Err(e) = Settings::load().and_then(|s| {
            execute(
                action,
                s,
                foreground,
                crate::JobOptions {
                    dialogs: true,
                    ..Default::default()
                },
            )
        }) {
            winui::error(&crate::localized_error(&e))
        }
        println!("{COMPLETE}");
        std::io::stdout().flush()?;
    }
    Ok(())
}
pub struct Worker {
    pub pid: u32,
    child: Child,
    input: ChildStdin,
}
impl Worker {
    pub fn start(host: isize) -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("capture-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().context("No worker input")?;
        let output = child.stdout.take().context("No worker output")?;
        let pid = child.id();
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if line == COMPLETE {
                    unsafe {
                        PostMessageW(host as _, DONE, pid as _, 0);
                    }
                }
            }
            unsafe {
                PostMessageW(host as _, EXITED, pid as _, 0);
            }
        });
        Ok(Self { pid, child, input })
    }
    pub fn start_action(&mut self, action: Action, foreground: isize) -> Result<()> {
        ensure!(self.child.try_wait()?.is_none(), "Capture worker exited");
        writeln!(self.input, "{} {foreground}", action as usize)?;
        self.input.flush()?;
        Ok(())
    }
    pub fn finish(self) {
        drop(self.input);
        let mut child = self.child;
        let _ = child.wait();
    }
}
