// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod prompt;
use crate::settings::wide;
use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};
pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}
pub fn small_icon() -> HICON {
    unsafe {
        LoadImageW(
            instance(),
            1usize as _,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        ) as _
    }
}
pub fn class(name: &str, proc: WNDPROC, background: HBRUSH) -> Result<()> {
    unsafe {
        let n = wide(name);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as _,
            hIconSm: small_icon(),
            lpfnWndProc: proc,
            hInstance: instance(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(instance(), 1usize as _),
            hbrBackground: background,
            lpszClassName: n.as_ptr(),
            ..Default::default()
        };
        ensure!(
            RegisterClassExW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS,
            "Cannot register {name}: {}",
            std::io::Error::last_os_error()
        );
        Ok(())
    }
}
pub struct Window(pub HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}
pub fn window(
    class: &str,
    title: &str,
    style: u32,
    ex: u32,
    xywh: [i32; 4],
    owner: HWND,
) -> Result<Window> {
    unsafe {
        let [x, y, w, h] = xywh;
        let hwnd = CreateWindowExW(
            ex,
            wide(class).as_ptr(),
            wide(title).as_ptr(),
            style,
            x,
            y,
            w,
            h,
            owner,
            null_mut(),
            instance(),
            null(),
        );
        ensure!(
            !hwnd.is_null(),
            "Cannot create {class}: {}",
            std::io::Error::last_os_error()
        );
        Ok(Window(hwnd))
    }
}
pub fn child(
    parent: HWND,
    kind: &str,
    label: &str,
    style: u32,
    id: usize,
    xywh: [i32; 4],
) -> Result<HWND> {
    unsafe {
        let [x, y, w, h] = xywh;
        let hwnd = CreateWindowExW(
            0,
            wide(kind).as_ptr(),
            wide(label).as_ptr(),
            style | WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            id as _,
            instance(),
            null(),
        );
        ensure!(!hwnd.is_null(), "Cannot create {label} control");
        SendMessageW(hwnd, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as _, 1);
        Ok(hwnd)
    }
}
pub fn message(parent: HWND, s: &str, style: u32) -> i32 {
    let heading = if style & MB_ICONERROR != 0 {
        "Error"
    } else {
        ""
    };
    prompt::show(parent, heading, s, &[(IDOK, "OK")]).unwrap_or_else(|_| unsafe {
        MessageBoxW(
            parent,
            wide(s).as_ptr(),
            wide("Zeuxis").as_ptr(),
            style | MB_SETFOREGROUND,
        )
    })
}
pub fn error(s: &str) {
    message(
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() },
        s,
        MB_ICONERROR | MB_OK,
    );
}
pub fn text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        let mut s = vec![0; (n + 1) as usize];
        let n = GetWindowTextW(hwnd, s.as_mut_ptr(), n + 1);
        String::from_utf16_lossy(&s[..n as usize])
    }
}
pub fn choose(title: &str, body: &str, buttons: &[(i32, &str)]) -> Result<i32> {
    prompt::show(
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() },
        title,
        body,
        buttons,
    )
}
pub fn update_prompt(parent: HWND, body: &str) -> Result<bool> {
    Ok(prompt::show(parent, "Zeuxis", body, &[(100, "Update"), (2, "Cancel")])? == 100)
}
pub fn folder(parent: HWND) -> Option<std::path::PathBuf> {
    unsafe {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
        let caption = wide(crate::i18n::tr("Choose the screenshot folder"));
        let info = BROWSEINFOW {
            hwndOwner: parent,
            lpszTitle: caption.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_EDITBOX,
            ..Default::default()
        };
        let id = SHBrowseForFolderW(&info);
        if id.is_null() {
            return None;
        }
        let mut path = [0u16; 260];
        let ok = SHGetPathFromIDListW(id, path.as_mut_ptr());
        CoTaskMemFree(id.cast());
        (ok != 0).then(|| {
            std::ffi::OsString::from_wide(
                &path[..path.iter().position(|&x| x == 0).unwrap_or(path.len())],
            )
            .into()
        })
    }
}
