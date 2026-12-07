// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Opt-in qualification against an interactive Windows desktop.
use std::{
    io::{BufRead, BufReader},
    os::windows::io::AsRawHandle,
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr::null_mut,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::ProcessStatus::*,
    UI::{Input::KeyboardAndMouse::VK_ESCAPE, WindowsAndMessaging::*},
};
const EXE: &str = env!("CARGO_BIN_EXE_zeuxis");
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn find(class: &str, pid: u32) -> HWND {
    unsafe {
        let mut h = null_mut();
        let class = wide(class);
        loop {
            h = FindWindowExW(null_mut(), h, class.as_ptr(), std::ptr::null());
            if h.is_null() {
                return h;
            }
            let mut owner = 0;
            GetWindowThreadProcessId(h, &mut owner);
            if owner == pid {
                return h;
            }
        }
    }
}
fn window(class: &str, pid: u32) -> HWND {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let h = find(class, pid);
        if !h.is_null() {
            return h;
        }
        assert!(Instant::now() < deadline, "missing {class}");
        thread::sleep(Duration::from_millis(5))
    }
}
fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(6);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}
fn caption(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n =
        unsafe { SendMessageW(h, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as _) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}
fn click(h: HWND, id: i32) {
    unsafe {
        let b = GetDlgItem(h, id);
        assert!(!b.is_null(), "missing button {id}");
        SendMessageW(b, BM_CLICK, 0, 0);
    }
}
fn page_control(pane: HWND, id: i32) -> HWND {
    until("settings control", || unsafe {
        !GetDlgItem(pane, id).is_null()
    });
    unsafe { GetDlgItem(pane, id) }
}
fn select(pane: HWND, id: i32, choice: usize) {
    unsafe {
        let field = page_control(pane, id);
        SendMessageW(field, CB_SETCURSEL, choice, 0);
        SendMessageW(
            pane,
            WM_COMMAND,
            id as usize | ((CBN_SELCHANGE as usize) << 16),
            field as _,
        );
    }
}
struct Resident(Child);
impl Drop for Resident {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
fn wait(rx: &mpsc::Receiver<String>, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    loop {
        let line = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|e| panic!("waiting for {marker}: {e}; received {seen:?}"));
        if std::env::var_os("ZEUXIS_BENCH_TRACE").is_some() {
            println!("{line}")
        }
        if line.ends_with(marker) {
            return;
        }
        seen.push(line)
    }
}
fn private_mib(child: &Child) -> f64 {
    unsafe {
        let mut mem = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as _,
            ..Default::default()
        };
        assert_ne!(
            GetProcessMemoryInfo(
                child.as_raw_handle(),
                (&mut mem as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(),
                mem.cb
            ),
            0
        );
        mem.PrivateWorkingSetSize as f64 / 1048576.
    }
}
fn check_tray_menu(host: HWND, pid: u32, dark: bool) {
    use windows_sys::Win32::{Graphics::Gdi::*, UI::Accessibility::*};
    unsafe {
        PostMessageW(host, WM_APP + 2, 1, WM_RBUTTONUP as _);
        let popup = window("#32768", pid);
        until("visible tray menu", || IsWindowVisible(popup) != 0);
        let menu = SendMessageW(popup, MN_GETHMENU, 0, 0) as HMENU;
        assert_eq!(GetMenuItemCount(menu), 8);
        assert_eq!(GetMenuItemID(menu, 6), 21);
        assert_eq!(
            GetMenuState(menu, 3, MF_BYCOMMAND) & MF_DISABLED != 0,
            !dark
        );
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as _,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        );
        let native = contrast.dwFlags & HCF_HIGHCONTRASTON != 0;
        assert_eq!(
            GetMenuState(menu, 1, MF_BYCOMMAND) & MF_OWNERDRAW == 0,
            native
        );
        if !native {
            let expected = if dark { 0x211f1e } else { 0xfafafa };
            let mut row = RECT::default();
            until("menu item bounds", || {
                GetMenuItemRect(null_mut(), menu, 1, &mut row) != 0
            });
            let mut pt = POINT {
                x: row.left + 9,
                y: (row.top + row.bottom) / 2,
            };
            ScreenToClient(popup, &mut pt);
            until("tray menu background", || {
                let dc = GetDC(popup);
                let color = GetPixel(dc, pt.x, pt.y);
                ReleaseDC(popup, dc);
                color == expected
            });
            let letter = if dark { b'I' } else { b'E' };
            let item = if dark { 6 } else { 7 };
            assert_eq!(
                SendMessageW(
                    host,
                    WM_MENUCHAR,
                    (MF_POPUP << 16) as usize | usize::from(letter),
                    menu as _
                ),
                ((MNC_EXECUTE << 16) | item) as isize
            );
        }
        SendMessageW(host, WM_CANCELMODE, 0, 0);
        until("tray menu dismissed", || IsWindow(popup) == 0);
    }
}
#[test]
#[ignore = "opens and cancels native overlays on the interactive desktop"]
fn resident_settings_and_overlay_latency() {
    let scratch = std::env::temp_dir().join(format!("zeuxis-qualification-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    // An incidental click on the real desktop must use the test destination.
    let initial = serde_json::json!({ "folder": scratch, "clipboard": "Off", "language": "English", "theme": "Light", "multi": "Disabled" });
    std::fs::write(scratch.join("settings.json"), initial.to_string()).unwrap();
    assert!(
        unsafe { FindWindowW(wide("Zeuxis.Resident").as_ptr(), std::ptr::null()) }.is_null(),
        "Exit the existing resident before running this test"
    );
    let mut command = Command::new(EXE);
    command
        .env("ZEUXIS_TRACE", "1")
        .env("ZEUXIS_SETTINGS_DIR", &scratch)
        .arg("tray")
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut tray = Resident(command.spawn().unwrap());
    let pid = tray.0.id();
    let read = tray.0.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(read).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    wait(&rx, "hotkeys ready");
    let startup = started.elapsed();
    let initial_memory = private_mib(&tray.0);
    let host = window("Zeuxis.Resident", pid);
    check_tray_menu(host, pid, false);
    let result = Command::new(EXE)
        .env("ZEUXIS_SETTINGS_DIR", &scratch)
        .arg("settings")
        .status()
        .unwrap();
    assert!(result.success());
    let form = window("Zeuxis.Preferences", pid);
    unsafe {
        let deadline = Instant::now() + Duration::from_secs(4);
        while IsWindowVisible(form) == 0 {
            assert!(
                Instant::now() < deadline,
                "settings did not finish initialization"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(GetClassLongPtrW(form, GCLP_HICON), 0);
        let pane = FindWindowExW(
            form,
            null_mut(),
            wide("Zeuxis.Preferences.Page").as_ptr(),
            std::ptr::null(),
        );
        assert!(!pane.is_null());
        select(pane, 200, 2);
        select(pane, 201, 2);
        click(form, 101);
        select(pane, 210, 2);
        click(form, 40);
        until("Swedish labels after Apply", || {
            caption(GetDlgItem(form, 41)) == "Avbryt"
        });
        assert!(IsWindowVisible(form) != 0);
        use windows_sys::Win32::{
            Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmGetWindowAttribute},
            UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        };
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as _,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            (&raw mut contrast).cast(),
            0,
        );
        let mut dark = 0i32;
        assert!(
            DwmGetWindowAttribute(
                form,
                DWMWA_USE_IMMERSIVE_DARK_MODE as _,
                (&raw mut dark).cast(),
                4
            ) >= 0
        );
        assert_eq!(dark != 0, contrast.dwFlags & HCF_HIGHCONTRASTON == 0);
        click(form, 102);
        let bind = page_control(pane, 220);
        let previous = caption(bind);
        click(pane, 220);
        until("shortcut recorder", || caption(bind) != previous);
        PostMessageW(bind, WM_KEYDOWN, VK_ESCAPE as _, 0);
        until("recording cancelled", || caption(bind) == previous);
        click(pane, 220);
        until("recording restarted", || caption(bind) != previous);
        PostMessageW(bind, WM_KEYDOWN, 0x7c, 0);
        until("recorded key", || caption(bind) == "F13");
        let tid = GetWindowThreadProcessId(form, null_mut());
        PostMessageW(
            bind,
            WM_KEYDOWN,
            windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_TAB as _,
            0,
        );
        until("keyboard tab traversal", || {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as _,
                ..Default::default()
            };
            GetGUIThreadInfo(tid, &mut info) != 0
                && info.hwndFocus != bind
                && IsChild(form, info.hwndFocus) != 0
        });
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, VK_F13,
        };
        assert_ne!(RegisterHotKey(null_mut(), 711, 0, u32::from(VK_F13)), 0);
        click(form, 40);
        let conflict = window("#32770", pid);
        until("shortcut conflict", || IsWindowVisible(conflict) != 0);
        assert_eq!(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(form),
            0
        );
        assert_eq!(caption(GetDlgItem(conflict, 3000)), "Fel");
        let mut prompt_dark = 0i32;
        assert!(
            DwmGetWindowAttribute(
                conflict,
                DWMWA_USE_IMMERSIVE_DARK_MODE as _,
                (&raw mut prompt_dark).cast(),
                4
            ) >= 0
        );
        assert_eq!(prompt_dark, dark);
        assert_eq!(
            GetWindowLongPtrW(GetDlgItem(conflict, IDOK), GWL_STYLE) as i32 & BS_TYPEMASK,
            BS_OWNERDRAW
        );
        PostMessageW(conflict, WM_COMMAND, IDOK as _, 0);
        until("conflict dismissed", || IsWindow(conflict) == 0);
        UnregisterHotKey(null_mut(), 711);
        click(form, 41);
        until("settings closed", || IsWindow(form) == 0);
        check_tray_menu(host, pid, true);
        // Exercise the exact broadcast Explorer emits after rebuilding its tray.
        let created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        PostMessageW(host, created, 0, 0);
        wait(&rx, "tray icon restored");
        use windows_sys::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
        let ident = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as _,
            hWnd: host,
            uID: 1,
            ..Default::default()
        };
        let mut rect = RECT::default();
        assert!(Shell_NotifyIconGetRect(&ident, &mut rect) >= 0);
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while !scratch.join("settings.json").is_file() {
        assert!(Instant::now() < deadline, "settings did not save");
        thread::sleep(Duration::from_millis(10));
    }
    let prefs: serde_json::Value =
        serde_json::from_slice(&std::fs::read(scratch.join("settings.json")).unwrap()).unwrap();
    assert_eq!(prefs["multi"], "PerDisplay");
    assert_eq!(prefs["theme"], "Dark");
    assert_eq!(prefs["language"], "Swedish");
    assert_eq!(prefs["keys"][0], "Ctrl+Shift+F5");
    let samples = std::env::var("ZEUXIS_BENCH_RUNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20)
        .max(1);
    let mut latencies = Vec::new();
    let gap = std::env::var("ZEUXIS_BENCH_GAP_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    for index in 0..samples {
        if index > 0 && gap > 0 {
            thread::sleep(Duration::from_millis(gap));
        }
        let t = Instant::now();
        unsafe {
            assert_ne!(PostMessageW(host, WM_HOTKEY, 1, 0), 0);
        }
        wait(&rx, "overlay ready");
        latencies.push(t.elapsed());
        let canvas = unsafe { FindWindowW(wide("Zeuxis.Selection").as_ptr(), std::ptr::null()) };
        assert!(!canvas.is_null());
        let mut worker = 0;
        unsafe {
            GetWindowThreadProcessId(canvas, &mut worker);
        }
        let bar = window("Zeuxis.Tools", worker);
        unsafe {
            SendMessageW(GetDlgItem(bar, 1), BM_CLICK, 0, 0);
            PostMessageW(canvas, WM_KEYDOWN, VK_ESCAPE as _, 0);
        }
        wait(&rx, "capture worker idle");
        assert!(find("Zeuxis.Selection", worker).is_null());
    }
    wait(&rx, "GPU worker released");
    let cold = latencies[0];
    latencies.sort();
    let p95 = latencies[(samples * 95).div_ceil(100) - 1];
    println!(
        "process creation to registered hotkeys {startup:?}; {samples} WM_HOTKEY-to-selectable-overlay trials: first {cold:?}, min {:?}, p95 {p95:?}; idle private working set before captures {initial_memory:.2} MiB, after {:.2} MiB",
        latencies[0],
        private_mib(&tray.0)
    );
    unsafe {
        PostMessageW(host, WM_CLOSE, 0, 0);
    }
    assert!(tray.0.wait().unwrap().success());
    let _ = std::fs::remove_file(scratch.join("settings.json"));
    let _ = std::fs::remove_file(scratch.join("settings.lock"));
    let _ = std::fs::remove_dir(scratch);
}
#[test]
#[ignore = "saves and verifies a screenshot of each available real display configuration"]
fn closed_app_capture() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/qualification");
    let config = exact_settings(&dir);
    let settings_path = config.join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    for (mode, template, separator, clock_char) in [
        ("screen", "{rfc3339}_{zone}", "Dash", '-'),
        ("all", "{iso8601}_{zone}", "Colon", '꞉'),
    ] {
        settings["filename"] = template.into();
        settings["time_separator"] = separator.into();
        std::fs::write(&settings_path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let folder = config.join(mode);
        let result = Command::new(EXE)
            .env("ZEUXIS_SETTINGS_DIR", &config)
            .args([
                "capture",
                mode,
                "--profile",
                "Qualification",
                "--verify",
                "--no-dialog",
                "--output",
            ])
            .arg(&folder)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        println!("{mode}: {}", String::from_utf8_lossy(&result.stdout).trim());
        let files = std::fs::read_dir(&folder)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(!files.is_empty());
        for file in files {
            assert!(
                file.file_type().unwrap().is_file(),
                "the zone must stay in the filename"
            );
            let path = file.path();
            let stem = path.file_stem().unwrap().to_str().unwrap();
            let (timestamp, zone) = stem.split_once('_').unwrap();
            assert!(!zone.is_empty());
            assert_eq!(timestamp.chars().nth(13), Some(clock_char));
            assert_eq!(timestamp.chars().nth(16), Some(clock_char));
        }
    }
}
fn exact_settings(root: &std::path::Path) -> PathBuf {
    let folder = root.join(format!("test-config-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let profile =
        serde_json::json!({"name":"Qualification","preset":"Exact","tasks":["Encode","Deliver"]});
    let bindings = ["Qualification"; 5];
    let settings =
        serde_json::json!({"language":"English","profiles":[profile],"bindings":bindings});
    std::fs::write(
        folder.join("settings.json"),
        serde_json::to_vec(&settings).unwrap(),
    )
    .unwrap();
    folder
}

#[test]
#[ignore = "draws a region through the real overlay and retries a failed native save dialog"]
fn area_capture_and_save_retry() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/qualification");
    std::fs::create_dir_all(&root).unwrap();
    let blocked = root.join(format!("retry-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&blocked)
        .unwrap();
    let config = exact_settings(&root);
    let mut app = Resident(
        Command::new(EXE)
            .env("ZEUXIS_SETTINGS_DIR", &config)
            .args(["capture", "area", "--verify", "--output"])
            .arg(&blocked)
            .env("ZEUXIS_TRACE", "1")
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let read = app.0.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for s in BufReader::new(read).lines().map_while(Result::ok) {
            if tx.send(s).is_err() {
                break;
            }
        }
    });
    wait(&rx, "overlay ready");
    let canvas = window("Zeuxis.Selection", app.0.id());
    assert!(find("Zeuxis.Tools", app.0.id()).is_null());
    unsafe {
        PostMessageW(canvas, WM_LBUTTONDOWN, 1, (48 << 16) | 32);
        PostMessageW(canvas, WM_MOUSEMOVE, 1, (79 << 16) | 63);
        PostMessageW(canvas, WM_LBUTTONUP, 0, (79 << 16) | 63);
    }
    let dialog = window("#32770", app.0.id());
    std::fs::remove_file(&blocked).unwrap();
    unsafe {
        // The dialog retains TaskDialog button IDs for callers and automation.
        let deadline = Instant::now() + Duration::from_secs(3);
        while IsWindowVisible(dialog) == 0 {
            assert!(
                Instant::now() < deadline,
                "save dialog did not become visible"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let path = config.join("settings.json");
        let mut settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        settings["language"] = "Swedish".into();
        settings["theme"] = "Dark".into();
        std::fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
        let changed = RegisterWindowMessageW(wide("Zeuxis.AppearanceChanged").as_ptr());
        PostMessageW(dialog, changed, 0, 0);
        until("open save prompt applies new language", || {
            caption(GetDlgItem(dialog, 100)) == "Försök igen"
        });
        SendMessageW(
            dialog,
            windows_sys::Win32::UI::Controls::TDM_CLICK_BUTTON as _,
            100,
            0,
        );
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "save retry timed out");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(app.0.wait().unwrap().success());
    assert_eq!(std::fs::read_dir(&blocked).unwrap().count(), 1);
}
