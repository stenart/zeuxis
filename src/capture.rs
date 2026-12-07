// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::frame::{Alpha, Color, Frame, Rect};
use crate::settings::WindowFraming;
use anyhow::{Context, Result, bail, ensure};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr, sync::mpsc, time::Duration};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::HMONITOR,
        },
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop, *},
    },
    core::{Interface, factory},
};
use windows_sys::Win32::{
    Devices::Display::*,
    Foundation::{GetLastError, POINT, RECT, SetLastError},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::*,
    },
    UI::{ColorSystem::GetICMProfileW, WindowsAndMessaging::*},
};

// Only the capture process opens a GPU device. All frame pools and the frozen
// preview share it, including consecutive actions during a short capture burst.
static DEVICE: std::sync::Mutex<Option<ID3D11Device>> = std::sync::Mutex::new(None);
pub fn device() -> Result<ID3D11Device> {
    unsafe {
        let mut cached = DEVICE
            .lock()
            .map_err(|_| anyhow::anyhow!("Capture device lock poisoned"))?;
        if let Some(dev) = cached.as_ref()
            && dev.GetDeviceRemovedReason().is_ok()
        {
            return Ok(dev.clone());
        }
        let mut device = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .context("Creating D3D11 device")?;
        let device = device.context("Missing D3D11 device")?;
        let guard = device.GetImmediateContext()?.cast::<ID3D11Multithread>()?;
        let _ = guard.SetMultithreadProtected(true);
        *cached = Some(device.clone());
        Ok(device)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub id: isize,
    pub bounds: Rect,
    pub name: String,
    pub color: Color,
}
pub fn rect(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}
pub fn pointer() -> Result<POINT> {
    let mut p = POINT::default();
    ensure!(
        unsafe { GetCursorPos(&mut p) } != 0,
        "Cannot read cursor position"
    );
    Ok(p)
}
fn active_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    unsafe {
        let mut np = 0;
        let mut nm = 0;
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != 0 {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            ptr::null_mut(),
        ) != 0
        {
            return Vec::new();
        }
        paths.truncate(np as usize);
        paths
    }
}
fn confirmed_sdr(paths: &[DISPLAYCONFIG_PATH_INFO], device: &[u16; 32]) -> bool {
    unsafe {
        let mut found = false;
        for path in paths {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&source) as _,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                || source.viewGdiDeviceName != *device
            {
                continue;
            }
            // Windows SDK 26100 adds this packet. The 0.61 bindings expose
            // only the older query, which does not distinguish HDR and WCG.
            #[repr(C)]
            struct AdvancedColor2 {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
                flags: u32,
                encoding: i32,
                bits: u32,
                active_mode: i32,
            }
            let mut current = AdvancedColor2 {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: 15,
                    size: size_of::<AdvancedColor2>() as _,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                flags: 0,
                encoding: 0,
                bits: 0,
                active_mode: 0,
            };
            if DisplayConfigGetDeviceInfo(&mut current.header) == 0 {
                if current.flags & 2 != 0 || current.active_mode != 0 || current.bits != 8 {
                    return false;
                }
                found = true;
                continue;
            }
            let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
            color.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                size: size_of_val(&color) as _,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut color.header) != 0
                || color.Anonymous.value & 2 != 0
                || color.bitsPerColorChannel != 8
            {
                return false;
            }
            found = true;
        }
        found
    }
}
fn profile(name: &[u16; 32]) -> Result<Option<std::sync::Arc<[u8]>>> {
    unsafe {
        let dc = CreateDCW(ptr::null(), name.as_ptr(), ptr::null(), ptr::null());
        ensure!(!dc.is_null(), "Cannot open display color context");
        let mut count = 0;
        GetICMProfileW(dc, &mut count, ptr::null_mut());
        if count == 0 {
            DeleteDC(dc);
            bail!("Display profile is unknown")
        }
        let mut path = vec![0; count as usize];
        let ok = GetICMProfileW(dc, &mut count, path.as_mut_ptr());
        DeleteDC(dc);
        ensure!(ok != 0, "Cannot resolve display color profile");
        let path =
            OsString::from_wide(&path[..path.iter().position(|&v| v == 0).unwrap_or(path.len())]);
        Ok(Some(
            std::fs::read(&path)
                .with_context(|| format!("Reading display profile {path:?}"))?
                .into(),
        ))
    }
}
pub fn monitors() -> Result<Vec<Monitor>> {
    unsafe {
        unsafe extern "system" fn collect(
            id: windows_sys::Win32::Graphics::Gdi::HMONITOR,
            _: HDC,
            _: *mut RECT,
            param: isize,
        ) -> i32 {
            unsafe { (*(param as *mut Vec<isize>)).push(id as isize) };
            1
        }
        let mut ids: Vec<isize> = Vec::new();
        ensure!(
            EnumDisplayMonitors(
                ptr::null_mut(),
                ptr::null(),
                Some(collect),
                &mut ids as *mut _ as _
            ) != 0
                && !ids.is_empty(),
            "No accessible Windows displays"
        );
        let paths = active_paths();
        ids.into_iter()
            .map(|id| {
                let mut info = MONITORINFOEXW::default();
                info.monitorInfo.cbSize = size_of_val(&info) as _;
                ensure!(
                    GetMonitorInfoW(id as _, &mut info.monitorInfo) != 0,
                    "Display disconnected"
                );
                let color = if confirmed_sdr(&paths, &info.szDevice) {
                    match profile(&info.szDevice) {
                        Ok(p) => Color::Sdr(p),
                        Err(_) => Color::ScRgb,
                    }
                } else {
                    Color::ScRgb
                };
                let name = String::from_utf16_lossy(
                    &info.szDevice[..info.szDevice.iter().position(|&x| x == 0).unwrap_or(32)],
                );
                Ok(Monitor {
                    id,
                    bounds: rect(info.monitorInfo.rcMonitor),
                    color,
                    name,
                })
            })
            .collect()
    }
}
pub struct Apartment;
impl Apartment {
    pub fn new() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}
struct Session(Direct3D11CaptureFramePool, GraphicsCaptureSession);
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.1.Close();
        let _ = self.0.Close();
    }
}

pub fn capture_monitor(m: &Monitor, cursor: bool) -> Result<Frame> {
    let _apt = Apartment::new()?;
    let item = monitor_item(m)?;
    crate::trace("monitor item ready");
    acquire(item, m.bounds, m.color.clone(), true, cursor)
}
struct DisplayItem {
    monitor: Monitor,
    item: GraphicsCaptureItem,
    closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
static ITEMS: std::sync::Mutex<Vec<DisplayItem>> = std::sync::Mutex::new(Vec::new());
fn monitor_item(m: &Monitor) -> Result<GraphicsCaptureItem> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    if let Some(existing) = ITEMS
        .lock()
        .unwrap()
        .iter()
        .find(|v| v.monitor == *m && !v.closed.load(Ordering::Acquire))
    {
        return Ok(existing.item.clone());
    }
    let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
    let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(HMONITOR(m.id as _)) }?;
    let closed = Arc::new(AtomicBool::new(false));
    let flag = closed.clone();
    item.Closed(&TypedEventHandler::new(move |_, _| {
        flag.store(true, Ordering::Release);
        Ok(())
    }))?;
    let mut cache = ITEMS.lock().unwrap();
    cache.retain(|v| v.monitor.id != m.id && !v.closed.load(Ordering::Acquire));
    cache.push(DisplayItem {
        monitor: m.clone(),
        item: item.clone(),
        closed,
    });
    Ok(item)
}
pub fn release_resources() {
    ITEMS.lock().unwrap().clear();
    *DEVICE.lock().unwrap() = None;
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WindowGeometry {
    outer: Rect,
    pub visible: Rect,
    pub client: Rect,
}
impl WindowGeometry {
    fn read(hwnd: isize) -> Result<Self> {
        let h = hwnd as _;
        let (mut outer, mut visible, mut client) =
            (RECT::default(), RECT::default(), RECT::default());
        unsafe {
            ensure!(
                IsWindow(h) != 0 && IsIconic(h) == 0 && GetWindowRect(h, &mut outer) != 0,
                "The selected window closed or was minimized"
            );
            if DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS as _,
                (&raw mut visible).cast(),
                size_of::<RECT>() as _,
            ) < 0
            {
                visible = outer;
            }
            ensure!(
                GetClientRect(h, &mut client) != 0,
                "Windows did not provide matching bounds for the client area."
            );
            SetLastError(0);
            // Passing both corners handles an HWND with a mirrored client coordinate system.
            ensure!(
                MapWindowPoints(h, ptr::null_mut(), (&raw mut client).cast(), 2) != 0
                    || GetLastError() == 0,
                "Windows did not provide matching bounds for the client area."
            );
        }
        Ok(Self {
            outer: rect(outer),
            visible: rect(visible),
            client: rect(client),
        })
    }
    pub fn selection(self, framing: WindowFraming) -> Rect {
        if framing == WindowFraming::Client {
            self.client
        } else {
            self.visible
        }
    }
    pub fn displayed_bounds(self, frames: &[Frame]) -> Result<Rect> {
        frames
            .iter()
            .filter_map(|f| self.visible.intersection(f.bounds))
            .reduce(Rect::union)
            .context("The selection does not intersect a display")
    }
}
pub fn visible_window(hwnd: isize) -> Result<WindowGeometry> {
    let mut cloaked = 0u32;
    unsafe {
        ensure!(
            IsWindowVisible(hwnd as _) != 0,
            "The selected window is not visible on this desktop."
        );
        DwmGetWindowAttribute(hwnd as _, DWMWA_CLOAKED as _, (&raw mut cloaked).cast(), 4);
        ensure!(
            cloaked == 0,
            "The selected window is not visible on this desktop."
        );
    }
    WindowGeometry::read(hwnd)
}
pub fn capture_window(hwnd: isize, cursor: bool, framing: WindowFraming) -> Result<Frame> {
    // Window swap-chain precision is unknown, even on an SDR monitor.
    window_frame(hwnd, Color::ScRgb, cursor, framing)
}
pub(super) fn window_frame(
    hwnd: isize,
    color: Color,
    cursor: bool,
    framing: WindowFraming,
) -> Result<Frame> {
    let _apt = Apartment::new()?;
    let geometry = WindowGeometry::read(hwnd)?;
    let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
    let item = unsafe { interop.CreateForWindow(HWND(hwnd as _)) }?;
    let mut frame = acquire(item, geometry.visible, color, false, cursor)?;
    ensure!(
        WindowGeometry::read(hwnd)? == geometry,
        "Window moved or resized during capture. Try again."
    );
    // WGC normally starts at the DWM visible bounds. GetWindowRect also
    // includes the invisible resize margins of a decorated top-level window.
    let source = [geometry.visible, geometry.outer, geometry.client]
        .into_iter()
        .find(|r| r.width() == frame.bounds.width() && r.height() == frame.bounds.height());
    if let Some(r) = source {
        frame.bounds = r;
    }
    match framing {
        WindowFraming::Client => {
            ensure!(
                source.is_some()
                    && frame.bounds.intersection(geometry.client) == Some(geometry.client),
                "Windows did not provide matching bounds for the client area."
            );
            frame.crop(geometry.client)
        }
        WindowFraming::Window => Ok(frame),
        WindowFraming::VisibleDesktop => {
            unreachable!("desktop-composed windows use display captures")
        }
    }
}
fn acquire(
    item: GraphicsCaptureItem,
    bounds: Rect,
    color: Color,
    display: bool,
    cursor: bool,
) -> Result<Frame> {
    unsafe {
        let dev = device()?;
        let ctx = dev.GetImmediateContext()?;
        crate::trace("D3D11 ready");
        let rt: IDirect3DDevice =
            CreateDirect3D11DeviceFromDXGIDevice(&dev.cast::<IDXGIDevice>()?)?.cast()?;
        let (pixel, dxformat) = match color {
            Color::ScRgb => (
                DirectXPixelFormat::R16G16B16A16Float,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
            ),
            _ => (
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DXGI_FORMAT_B8G8R8A8_UNORM,
            ),
        };
        let size = item.Size()?;
        ensure!(size.Width > 0 && size.Height > 0, "Empty capture item");
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt, pixel, 1, size)?;
        let session = Session(pool.clone(), pool.CreateCaptureSession(&item)?);
        let (send, receive) = mpsc::sync_channel(1);
        let handler = TypedEventHandler::new(move |_, _| {
            let _ = send.try_send(());
            Ok(())
        });
        let token = pool.FrameArrived(&handler)?;
        session.1.SetIsCursorCaptureEnabled(cursor)?;
        // Older Windows 11 releases do not expose this optional frame-pacing hint.
        let _ = session
            .1
            .SetMinUpdateInterval(windows::Foundation::TimeSpan { duration: 0 });
        session.1.StartCapture()?;
        crate::trace("capture session started");
        receive
            .recv_timeout(Duration::from_secs(5))
            .context("Windows did not deliver a capture frame")?;
        let frame = pool.TryGetNextFrame()?;
        pool.RemoveFrameArrived(token)?;
        crate::trace("received frame");
        let actual = frame.ContentSize()?;
        let timestamp = frame.SystemRelativeTime()?.duration;
        ensure!(
            actual.Width > 0 && actual.Height > 0,
            "Capture item is unavailable"
        );
        if display
            && (bounds.width() != actual.Width as usize
                || bounds.height() != actual.Height as usize)
        {
            bail!("Display geometry changed during capture")
        }
        let texture: ID3D11Texture2D = frame
            .Surface()?
            .cast::<IDirect3DDxgiInterfaceAccess>()?
            .GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        ensure!(
            desc.Format == dxformat
                && desc.Width >= actual.Width as u32
                && desc.Height >= actual.Height as u32,
            "Capture changed during readback. Retry the capture."
        );
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as _;
        let mut staging = None;
        dev.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.unwrap();
        ctx.CopyResource(&staging, &texture);
        let pitch = actual.Width as usize * color.stride();
        let height = actual.Height as usize;
        let mut data = Vec::new();
        data.try_reserve_exact(pitch.checked_mul(height).context("Capture is too large")?)?;
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        for y in 0..height {
            data.extend_from_slice(std::slice::from_raw_parts(
                map.pData.cast::<u8>().add(y * map.RowPitch as usize),
                pitch,
            ))
        }
        ctx.Unmap(&staging, 0);
        frame.Close()?;
        crate::trace("readback complete");
        let bounds = Rect {
            right: bounds
                .x
                .checked_add(actual.Width)
                .context("Invalid window position")?,
            bottom: bounds
                .y
                .checked_add(actual.Height)
                .context("Invalid window position")?,
            ..bounds
        };
        Frame::new(bounds, color, Alpha::Associated, data, timestamp)
    }
}
pub fn freeze(monitors: &[Monitor], cursor: bool) -> Result<Vec<Frame>> {
    std::thread::scope(|scope| {
        let jobs: Vec<_> = monitors
            .iter()
            .map(|m| scope.spawn(move || capture_monitor(m, cursor)))
            .collect();
        jobs.into_iter()
            .map(|j| {
                j.join()
                    .map_err(|_| anyhow::anyhow!("Capture worker terminated"))?
            })
            .collect()
    })
}
pub fn signal(m: &Monitor) -> Result<String> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                j += 1;
                let d = o.cast::<IDXGIOutput6>()?.GetDesc1()?;
                if d.Monitor.0 as isize == m.id {
                    let name = if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                        "HDR PQ Rec.2020"
                    } else if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 {
                        "SDR gamma 2.2 Rec.709"
                    } else {
                        "Other color space"
                    };
                    return Ok(crate::i18n::signal_info(
                        d.BitsPerColor,
                        name,
                        d.ColorSpace.0,
                    ));
                }
            }
        }
        bail!("Output signal unavailable")
    }
}
