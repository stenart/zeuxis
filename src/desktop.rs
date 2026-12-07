// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#[path = "tray_menu.rs"]
mod tray_menu;
use crate::worker::{DONE, EXITED, IDLE_TIMER, KEEP_WARM_MS, Worker};
use crate::{
    Action, Settings,
    frame::Multi,
    i18n::tr,
    preferences::{self, APPLY, CANCEL, Form, OK},
    settings::{key, wide},
    winui::*,
};
use anyhow::{Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::*,
    System::Threading::CreateMutexW,
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
const EVENT: u32 = WM_APP + 1;
const CALLBACK: u32 = WM_APP + 2;
const MENU: u32 = WM_APP + 3;
const SETTINGS: usize = 21;
const QUIT: usize = 22;
const UPDATE: usize = 23;
const BALLOON: usize = 24;
const HOST: &str = "Zeuxis.Resident";
const RESTORE_ICON: u32 = WM_APP + 6;
const TRAY_RETRY: usize = 2;
const SAVED: u32 = WM_APP + 7;
pub fn notify_saved(count: usize) -> bool {
    unsafe {
        let host = FindWindowW(wide(HOST).as_ptr(), null());
        !host.is_null() && PostMessageW(host, SAVED, count, 0) != 0
    }
}
static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe {
        match m {
            m if TASKBAR_CREATED.get() == Some(&m) => {
                PostMessageW(h, RESTORE_ICON, 0, 0);
                0
            }
            WM_COMMAND => {
                PostMessageW(h, EVENT, w & 0xffff, 0);
                0
            }
            WM_CLOSE => {
                PostMessageW(h, EVENT, CANCEL, 0);
                0
            }
            CALLBACK => {
                match l as u32 {
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        PostMessageW(h, MENU, 0, 0);
                    }
                    NIN_BALLOONUSERCLICK => {
                        PostMessageW(h, EVENT, BALLOON, 0);
                    }
                    WM_LBUTTONDBLCLK => {
                        PostMessageW(h, EVENT, SETTINGS, 0);
                    }
                    _ => (),
                }
                0
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}
struct Tray {
    data: NOTIFYICONDATAW,
}
impl Tray {
    fn notify(&self, text: &str) {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as _,
            hWnd: self.data.hWnd,
            uID: self.data.uID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };
        let body = wide(text);
        let title = wide("Zeuxis");
        let len = body.len().min(data.szInfo.len() - 1);
        data.szInfo[..len].copy_from_slice(&body[..len]);
        data.szInfoTitle[..title.len()].copy_from_slice(&title);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
    fn refresh_tip(&mut self) {
        self.data.szTip.fill(0);
        let tip = wide(tr("Zeuxis — screenshots"));
        self.data.szTip[..tip.len()].copy_from_slice(&tip);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &self.data);
        }
    }
    fn new(h: HWND) -> Result<Self> {
        unsafe {
            let mut data = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as _,
                hWnd: h,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_TIP | NIF_ICON,
                uCallbackMessage: CALLBACK,
                hIcon: small_icon(),
                ..Default::default()
            };
            let tip = wide(tr("Zeuxis — screenshots"));
            data.szTip[..tip.len()].copy_from_slice(&tip);
            ensure!(
                Shell_NotifyIconW(NIM_ADD, &data) != 0,
                "Could not add the notification icon"
            );
            Ok(Self { data })
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.data);
        }
    }
}
// Hold existing registrations until all new registrations and the settings
// write succeed. Swapping bindings reuses the same registrations.
struct Registration {
    host: HWND,
    id: i32,
    chord: (u32, u32),
}
impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            UnregisterHotKey(self.host, self.id);
        }
    }
}
type StagedBindings = (Vec<Registration>, Vec<(i32, usize)>);
#[derive(Default)]
struct Hotkeys {
    active: Vec<Registration>,
    actions: Vec<(i32, usize)>,
}
impl Hotkeys {
    fn stage(&self, h: HWND, s: &Settings) -> Result<StagedBindings> {
        let mut staged = Vec::<Registration>::new();
        let mut actions = Vec::new();
        for (i, binding) in s.keys.iter().enumerate() {
            if i == 2 && s.multi == Multi::Disabled {
                continue;
            }
            let Some(chord) = key(binding)? else { continue };
            let id = if let Some(r) = self.active.iter().find(|r| r.chord == chord) {
                r.id
            } else {
                let used = |id| self.active.iter().chain(&staged).any(|r| r.id == id);
                let preferred = i as i32 + 1;
                let id = if !used(preferred) {
                    preferred
                } else {
                    (50..100).find(|&v| !used(v)).unwrap()
                };
                ensure!(
                    unsafe { RegisterHotKey(h, id, chord.0, chord.1) } != 0,
                    "{} · {binding}",
                    tr("Windows could not register this shortcut")
                );
                staged.push(Registration { host: h, id, chord });
                id
            };
            actions.push((id, i + 1));
        }
        Ok((staged, actions))
    }
    fn commit(&mut self, staged: Vec<Registration>, actions: Vec<(i32, usize)>) {
        self.active
            .retain(|r| actions.iter().any(|(id, _)| *id == r.id));
        self.active.extend(staged);
        self.actions = actions;
    }
    fn action(&self, id: usize) -> usize {
        self.actions
            .iter()
            .find(|(n, _)| *n == id as i32)
            .map_or(0, |(_, a)| *a)
    }
}
// Preserve concurrent changes to preferences that this draft did not edit,
// including the worker's remembered output consent.
fn merge_value(
    base: &serde_json::Value,
    new: &serde_json::Value,
    current: &mut serde_json::Value,
    field: &str,
) -> Result<()> {
    use serde_json::Value;
    const CONFLICT: &str =
        "This setting changed in another window. Reopen Settings to load the latest value.";
    if base == new || current == new {
        return Ok(());
    }
    if base == current {
        *current = new.clone();
        return Ok(());
    }
    match (base, new, current) {
        (Value::Object(a), Value::Object(b), Value::Object(c)) => {
            for (key, value) in b {
                let old = a
                    .get(key)
                    .ok_or_else(|| anyhow::anyhow!("{}", tr(CONFLICT)))?;
                let latest = c
                    .get_mut(key)
                    .ok_or_else(|| anyhow::anyhow!("{}", tr(CONFLICT)))?;
                merge_value(old, value, latest, key)?;
            }
        }
        (Value::Array(a), Value::Array(b), Value::Array(c))
            if matches!(field, "profiles" | "outputs" | "destinations") =>
        {
            fn names(values: &[Value]) -> Vec<&str> {
                values
                    .iter()
                    .filter_map(|v| v.get("name")?.as_str())
                    .collect()
            }
            let order = names(a);
            ensure!(order == names(b) && order == names(c), "{}", tr(CONFLICT));
            // All three arrays contain exactly the same named records in
            // the same order. A concurrent add, rename or reorder conflicts.
            for ((old, new), latest) in a.iter().zip(b).zip(c) {
                merge_value(old, new, latest, field)?;
            }
        }
        (Value::Array(a), Value::Array(b), Value::Array(c))
            if matches!(field, "keys" | "bindings") =>
        {
            ensure!(a.len() == b.len() && b.len() == c.len(), "{}", tr(CONFLICT));
            for ((old, new), latest) in a.iter().zip(b).zip(c) {
                merge_value(old, new, latest, field)?;
            }
        }
        _ => anyhow::bail!("{}", tr(CONFLICT)),
    }
    Ok(())
}
fn merge_draft(f: &Form, current: &mut Settings) -> Result<()> {
    let mut merged = serde_json::to_value(&*current)?;
    merge_value(
        &serde_json::to_value(&f.original)?,
        &serde_json::to_value(&f.draft)?,
        &mut merged,
        "",
    )?;
    *current = serde_json::from_value(merged)?;
    current.validate()
}
pub fn run(only_settings: bool) -> Result<()> {
    run_with_updates(only_settings, crate::updates::Updates::new)
}
fn run_with_updates(
    only_settings: bool,
    make_updates: impl FnOnce(HWND) -> crate::updates::Updates,
) -> Result<()> {
    unsafe {
        let name = wide("Local\\Zeuxis.Resident");
        let mutex = if only_settings {
            null_mut()
        } else {
            let m = CreateMutexW(null(), 0, name.as_ptr());
            ensure!(!m.is_null(), "Cannot create tray mutex");
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(m);
                return Ok(());
            }
            m
        };
        struct Guard(HANDLE);
        impl Drop for Guard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        CloseHandle(self.0);
                    }
                }
            }
        }
        let _instance = Guard(mutex);
        if only_settings {
            let host = FindWindowW(wide(HOST).as_ptr(), null());
            if !host.is_null() {
                PostMessageW(host, EVENT, SETTINGS, 0);
                return Ok(());
            }
        }
        let host_class = if only_settings {
            "Zeuxis.SettingsHost"
        } else {
            HOST
        };
        class(host_class, Some(proc), null_mut())?;
        preferences::register_classes()?;
        let host = window(
            host_class,
            "Zeuxis",
            0,
            WS_EX_TOOLWINDOW,
            [0, 0, 0, 0],
            null_mut(),
        )?;
        let h = host.0;
        let mut settings = Settings::load()?;
        crate::i18n::set_language(settings.language);
        let mut keys = Hotkeys::default();
        let mut tray = if only_settings {
            None
        } else {
            Some(Tray::new(h)?)
        };
        if !only_settings {
            let result = keys
                .stage(h, &settings)
                .map(|(new, actions)| keys.commit(new, actions));
            crate::trace("hotkeys ready");
            if let Err(e) = result {
                error(&crate::localized_error(&e));
            }
        }
        TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        let mut form = None;
        if let Err(e) = crate::changelog::after_update(|| {
            form = Some(Form::changelog(&settings)?);
            Ok(())
        }) {
            eprintln!("Opening release notes: {e:#}");
        }
        if only_settings && form.is_none() {
            form = Some(Form::new(&settings)?);
        }
        let mut worker: Option<Worker> = None;
        let mut busy = false;
        let mut updates = make_updates(h);
        let close_for_maintenance =
            RegisterWindowMessageW(wide("Zeuxis.CloseForMaintenance").as_ptr());
        let mut closing = false;
        let mut update_balloon = false;
        let mut wait_notice = false;
        if updates.active(&settings) {
            SetTimer(h, crate::updates::TIMER, 60_000, None);
            PostMessageW(h, crate::updates::WAKE, 0, 0);
        }
        loop {
            let mut msg = MSG::default();
            let status = GetMessageW(&mut msg, null_mut(), 0, 0);
            if status <= 0 {
                break;
            }
            if msg.message == close_for_maintenance && msg.hwnd == h {
                closing = true;
                if let Some(f) = form.as_ref().filter(|f| f.dirty()) {
                    message(
                        f.window.0,
                        &tr("Apply or cancel your changes so Zeuxis can close."),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
            if msg.hwnd == h
                && (msg.message == crate::updates::WAKE
                    || msg.message == WM_TIMER && msg.wParam == crate::updates::TIMER)
            {
                if let Err(e) = updates.tick(&settings) {
                    error(&format!(
                        "{}\n{e:#}",
                        tr("The update could not be installed.")
                    ));
                    if only_settings && form.is_none() {
                        break;
                    }
                }
                if let Some(offer) = updates.announcement(&settings) {
                    let focused = form.as_ref().filter(|f| {
                        IsIconic(f.window.0) == 0
                            && GetAncestor(GetForegroundWindow(), GA_ROOTOWNER) == f.window.0
                    });
                    if let Some(f) = focused {
                        if update_prompt(f.window.0, &offer.description())? {
                            updates.accept(offer);
                        }
                    } else {
                        if tray.is_none() {
                            tray = Some(Tray::new(h)?);
                        }
                        if let Some(icon) = &tray {
                            icon.notify(&offer.description());
                            update_balloon = true;
                        }
                    }
                }
            }
            if closing || updates.ready() {
                let dirty = form.as_ref().is_some_and(Form::dirty);
                if !busy && !dirty {
                    if closing {
                        break;
                    }
                    match updates.launch(only_settings) {
                        Ok(()) => break,
                        Err(e) => error(&format!(
                            "{}\n{e:#}",
                            tr("The update could not be installed.")
                        )),
                    }
                } else if dirty && !closing && !wait_notice {
                    wait_notice = true;
                    message(
                        form.as_ref().unwrap().window.0,
                        &tr("Apply or cancel your settings changes to finish updating."),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
            if let Some(f) = &mut form {
                match f.handle(&msg) {
                    Ok(true) => continue,
                    Err(e) => {
                        error(&crate::localized_error(&e));
                        continue;
                    }
                    _ => (),
                }
            }
            let mut cmd = 0;
            let mut foreground = GetForegroundWindow() as isize;
            if !only_settings
                && msg.hwnd == h
                && (msg.message == RESTORE_ICON
                    || (msg.message == WM_TIMER && msg.wParam == TRAY_RETRY))
            {
                drop(tray.take());
                match Tray::new(h) {
                    Ok(icon) => {
                        tray = Some(icon);
                        KillTimer(h, TRAY_RETRY);
                        crate::trace("tray icon restored");
                    }
                    Err(_) => {
                        SetTimer(h, TRAY_RETRY, 2000, None);
                    }
                }
                continue;
            }
            if msg.message == SAVED && msg.hwnd == h {
                if let Some(icon) = &tray {
                    icon.notify(&crate::i18n::saved_count(msg.wParam));
                    update_balloon = false;
                }
                continue;
            }
            if msg.message == MENU {
                if foreground == h as isize
                    || foreground == FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) as isize
                {
                    foreground = crate::overlay::windows().first().map(|w| w.id).unwrap_or(0)
                }
                cmd = match tray_menu::popup(h, &settings, updates.offer(&settings)) {
                    Ok(command) => command,
                    Err(e) => {
                        error(&crate::localized_error(&e));
                        continue;
                    }
                };
                if cmd == 0
                    && let Some(icon) = &tray
                {
                    Shell_NotifyIconW(NIM_SETFOCUS, &icon.data);
                }
            } else if msg.message == WM_HOTKEY {
                cmd = keys.action(msg.wParam);
            } else if matches!(msg.message, EVENT | preferences::EVENT) {
                cmd = msg.wParam & 65535;
            }
            if msg.message == DONE && worker.as_ref().is_some_and(|w| w.pid == msg.wParam as u32) {
                busy = false;
                settings = Settings::load()?;
                SetTimer(h, IDLE_TIMER, KEEP_WARM_MS, None);
                crate::trace("capture worker idle");
                continue;
            }
            if msg.message == EXITED && worker.as_ref().is_some_and(|w| w.pid == msg.wParam as u32)
            {
                worker = None;
                if busy {
                    error(&tr(
                        "The capture worker exited before completing the action.",
                    ));
                    busy = false
                }
                continue;
            }
            if msg.message == WM_TIMER && msg.wParam == IDLE_TIMER && !busy {
                KillTimer(h, IDLE_TIMER);
                if let Some(w) = worker.take() {
                    w.finish();
                }
                crate::trace("GPU worker released");
                continue;
            }
            match cmd {
                BALLOON if !update_balloon => (),
                UPDATE | BALLOON => {
                    if let Some(offer) = updates.offer(&settings).cloned() {
                        let owner = form.as_ref().map_or(h, |f| f.window.0);
                        SetForegroundWindow(owner);
                        if update_prompt(owner, &offer.description())? {
                            updates.accept(offer);
                        }
                    }
                }
                1..=5 if !busy && !closing && !updates.ready() => {
                    KillTimer(h, IDLE_TIMER);
                    if worker.is_none() {
                        worker = Some(Worker::start(h as isize)?);
                    }
                    match worker
                        .as_mut()
                        .unwrap()
                        .start_action(Action::LIST[cmd - 1], foreground)
                    {
                        Ok(()) => busy = true,
                        Err(e) => {
                            worker = None;
                            error(&crate::localized_error(&e));
                        }
                    }
                }
                SETTINGS => {
                    if let Some(f) = &form {
                        SetForegroundWindow(f.window.0);
                    } else {
                        form = Some(Form::new(&Settings::load()?)?)
                    }
                }
                APPLY | OK => {
                    if let Some(f) = &mut form {
                        let mut pending = None;
                        if let Err(error) = f.read() {
                            message(
                                f.window.0,
                                &crate::localized_error(&error),
                                MB_ICONERROR | MB_OK,
                            );
                            continue;
                        }
                        let updated = Settings::update(|latest| {
                            merge_draft(f, latest)?;
                            pending = Some(keys.stage(h, latest)?);
                            Ok(())
                        });
                        match updated {
                            Err(e) => {
                                let detail = format!("{e:#}");
                                f.show_invalid(&detail)?;
                                message(
                                    f.window.0,
                                    &crate::localized_error(&e),
                                    MB_ICONERROR | MB_OK,
                                );
                            }
                            Ok(s) => {
                                let (new, actions) = pending.take().unwrap();
                                if !only_settings {
                                    keys.commit(new, actions);
                                }
                                settings = s;
                                if updates.active(&settings) {
                                    SetTimer(h, crate::updates::TIMER, 60_000, None);
                                } else {
                                    KillTimer(h, crate::updates::TIMER);
                                    update_balloon = false;
                                    updates.tick(&settings)?;
                                }
                                PostMessageW(h, crate::updates::WAKE, 0, 0);
                                crate::i18n::set_language(settings.language);
                                if let Some(icon) = &mut tray {
                                    icon.refresh_tip();
                                }
                                PostMessageW(
                                    HWND_BROADCAST,
                                    preferences::appearance_message(),
                                    0,
                                    0,
                                );
                                if cmd == OK {
                                    form = None;
                                    if only_settings && !updates.pending() {
                                        break;
                                    }
                                } else {
                                    f.committed(&settings)?;
                                }
                            }
                        }
                    }
                }
                CANCEL => {
                    form = None;
                    if updates.pending() || closing {
                        PostMessageW(h, crate::updates::WAKE, 0, 0);
                    } else if only_settings || msg.hwnd == h {
                        break;
                    }
                }
                QUIT => break,
                _ => {
                    if let Some(f) = &mut form
                        && f.navigation(&msg)
                    {
                        continue;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        drop(keys);
        drop(tray);
        drop(form);
        if let Some(w) = worker {
            w.finish();
        }
        Ok(())
    }
}
#[cfg(test)]
#[path = "desktop_update_tests.rs"]
mod update_tests;
#[cfg(test)]
mod tests {
    use super::merge_value;
    use serde_json::json;

    #[test]
    fn apply_preserves_concurrent_consent_and_detects_changed_output_identity() {
        let old = json!({"outputs":[{"name":"Original","quality":100,"allowed":[]},{"name":"Preview","quality":80,"allowed":[]}]});
        let mut draft = old.clone();
        draft["outputs"][1]["quality"] = json!(85);
        let mut latest = old.clone();
        latest["outputs"][0]["allowed"] = json!(["Color"]);
        merge_value(&old, &draft, &mut latest, "").unwrap();
        assert_eq!(latest["outputs"][0]["allowed"], json!(["Color"]));
        assert_eq!(latest["outputs"][1]["quality"], json!(85));
        latest["outputs"].as_array_mut().unwrap().swap(0, 1);
        assert!(merge_value(&old, &draft, &mut latest, "").is_err());
    }
}
