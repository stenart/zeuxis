// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    Globalization::GetUserDefaultUILanguage,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::*, WindowsAndMessaging::*},
};
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn language(en: &str, sv: &str) -> Vec<u16> {
    wide(if unsafe { GetUserDefaultUILanguage() } & 0x3ff == 0x1d {
        sv
    } else {
        en
    })
}
const DWLP_USER: i32 = (size_of::<LRESULT>() + size_of::<DLGPROC>()) as i32;
struct Choices {
    uninstall: bool,
    flags: [bool; 2],
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        match msg {
            WM_INITDIALOG => {
                SetWindowLongPtrW(h, DWLP_USER, l);
                let c = &*(l as *const Choices);
                let label = |id, en, sv| SetDlgItemTextW(h, id, language(en, sv).as_ptr());
                label(IDCANCEL, "Cancel", "Avbryt");
                if c.uninstall {
                    SetWindowTextW(
                        h,
                        language("Uninstall Zeuxis", "Avinstallera Zeuxis").as_ptr(),
                    );
                    label(
                        10,
                        "Remove Zeuxis from this Windows account?",
                        "Vill du ta bort Zeuxis från det här Windows-kontot?",
                    );
                    label(
                        11,
                        "Keep my settings and capture counter",
                        "Behåll mina inställningar och bildräknaren",
                    );
                    ShowWindow(GetDlgItem(h, 12), SW_HIDE);
                    label(IDOK, "Uninstall", "Avinstallera");
                } else {
                    SetWindowTextW(h, language("Install Zeuxis", "Installera Zeuxis").as_ptr());
                    label(
                        10,
                        "Install Zeuxis for this Windows account.",
                        "Installera Zeuxis för det här Windows-kontot.",
                    );
                    label(11, "Add to the Start menu", "Lägg till på Start-menyn");
                    label(12, "Create a desktop shortcut", "Skapa en skrivbordsgenväg");
                    label(IDOK, "Install", "Installera");
                }
                for (i, &on) in c.flags.iter().enumerate() {
                    CheckDlgButton(
                        h,
                        11 + i as i32,
                        if on { BST_CHECKED } else { BST_UNCHECKED },
                    );
                }
                1
            }
            WM_CLOSE => {
                EndDialog(h, IDCANCEL as _);
                1
            }
            WM_COMMAND if matches!((w & 65535) as i32, IDOK | IDCANCEL) => {
                let c = &mut *(GetWindowLongPtrW(h, DWLP_USER) as *mut Choices);
                for (i, on) in c.flags.iter_mut().enumerate() {
                    *on = IsDlgButtonChecked(h, 11 + i as i32) == BST_CHECKED;
                }
                EndDialog(h, (w & 65535) as _);
                1
            }
            _ => 0,
        }
    }
}
pub fn choose(uninstall: bool, flags: [bool; 2]) -> Result<Option<[bool; 2]>> {
    let mut c = Choices { uninstall, flags };
    let answer = unsafe {
        DialogBoxParamW(
            GetModuleHandleW(null()),
            101usize as _,
            null_mut(),
            Some(proc),
            (&raw mut c) as _,
        )
    };
    ensure!(
        answer != -1,
        "Cannot open Zeuxis setup dialog: {}",
        std::io::Error::last_os_error()
    );
    Ok((answer == IDOK as isize).then_some(c.flags))
}
