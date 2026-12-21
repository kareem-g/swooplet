//! Windows: UI Automation for the window in front, SendInput for mouse and keyboard,
//! GDI for pictures, and the window and app handling around them.
//!
//! SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0
//! Portions adapted from NVIDIA NOCA (https://github.com/NVIDIA/NOCA),
//! Copyright (c) NVIDIA CORPORATION & AFFILIATES, Apache-2.0:
//! controllers/computer_controller/platforms/windows/{semantic,visual,native}.py,
//! controllers/computer_controller/services/input_controller.py and
//! controllers/computer_controller/docs/windows-uia-semantic-provider.md.
//! The approach ported here: one MTA COM apartment for UI Automation on a worker
//! thread, breadth-first tree walks under node/depth/deadline bounds, typed
//! control-pattern mutations (never coordinate fallback when a pattern answers),
//! protected (password) values never read, stale/covered target checks before
//! physical input, SendInput batches with held-input cleanup, per-monitor-v2 DPI
//! awareness, and GDI screen capture.
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swooplet_brain::apps::{normalize as norm_app, AppEntry};
use swooplet_brain::ears::base64;
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::words::{menu_name, How, Item, Platform, Row, Screen};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::core::{BOOL, BSTR, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationRangeValuePattern,
    IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern, IUIAutomationTextPattern,
    IUIAutomationTogglePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern, IUIAutomationWindowPattern,
    TreeScope_Descendants, TreeScope_Subtree, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_RangeValuePatternId,
    UIA_ScrollPatternId, UIA_SelectionItemPatternId, UIA_TextPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowPatternId,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, SetFocus, VkKeyScanW, INPUT, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, KEYBD_EVENT_FLAGS,
    MAPVK_VK_TO_VSC, MOUSEINPUT, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHGetKnownFolderPath, ShellExecuteW, ShellLink, FOLDERID_CommonPrograms, FOLDERID_Programs,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetMenu, GetMenuItemCount, GetMenuItemID, GetMenuState, GetMenuStringW, GetSubMenu, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, MoveWindow, PostMessageW, SetForegroundWindow, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SwitchToThisWindow, WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GWL_STYLE,
    HMENU, HWND_TOPMOST, MF_BYPOSITION, MF_DISABLED, MF_GRAYED, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_CANCELMODE, WM_CLOSE, WM_COMMAND, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_THICKFRAME,
};

// ---------- small Win32 helpers ----------

fn h_from(v: isize) -> HWND {
    HWND(v as *mut c_void)
}
fn hval(h: HWND) -> isize {
    h.0 as isize
}
/// Diagnostic lines go to SWOOPLET_LOG when it names a file (tests only; never normal runs).
fn trace_line(msg: impl AsRef<str>) {
    if let Ok(v) = std::env::var("SWOOPLET_LOG") {
        if v != "1" {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(v) {
                use std::io::Write;
                let _ = writeln!(f, "[host] {}", msg.as_ref());
            }
        }
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
fn window_title(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) };
    if n <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (n + 1) as usize];
    let got = unsafe { GetWindowTextW(h, &mut buf) };
    if got <= 0 { String::new() } else { from_wide(&buf[..got as usize]) }
}
fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    if n <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..n as usize]) }
}
fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)); }
    pid
}
fn rect_of_window(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return None;
    }
    let (w, hh) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
    (w > 0.0 && hh > 0.0).then_some(Rect { x: r.left as f64, y: r.top as f64, w, h: hh })
}
fn exe_of_pid(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}
fn stem(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}
fn exe_stem(path: &str) -> String {
    let s = stem(path);
    let lower = s.to_ascii_lowercase();
    if lower.ends_with(".exe") { s } else { s }
}
fn same_path(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
}
fn process_elevated(pid: u32) -> bool {
    if pid == unsafe { GetCurrentProcessId() } {
        return false;
    }
    let Ok(proc) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return true; // cannot open it: higher integrity level or protected
    };
    let mut token = windows::Win32::Foundation::HANDLE::default();
    let mut elevated = false;
    if unsafe { OpenProcessToken(proc, TOKEN_QUERY, &mut token) }.is_ok() {
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        if unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut info as *mut _ as *mut c_void),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            )
        }
        .is_ok()
        {
            elevated = info.TokenIsElevated != 0;
        }
        let _ = unsafe { CloseHandle(token) };
    }
    let _ = unsafe { CloseHandle(proc) };
    elevated
}

fn self_elevated() -> bool {
    let mut token = windows::Win32::Foundation::HANDLE::default();
    let mut elevated = false;
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
            let mut info = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            if GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut info as *mut _ as *mut c_void),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            )
            .is_ok()
            {
                elevated = info.TokenIsElevated != 0;
            }
            let _ = CloseHandle(token);
        }
    }
    elevated
}

#[derive(Clone)]
struct WinInfo {
    hwnd: isize,
    pid: u32,
    title: String,
    class: String,
    exe: String,
    rect: Option<Rect>,
    minimized: bool,
}
fn visible_windows() -> Vec<WinInfo> {
    let mut out: Vec<WinInfo> = Vec::new();
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            let list = &mut *(lp.0 as *mut Vec<WinInfo>);
            let pid = pid_of(h);
            let class = class_name(h);
            if pid == GetCurrentProcessId() || class == "Progman" || class == "WorkerW" || class == "Shell_TrayWnd" {
                return BOOL(1);
            }
            if !IsWindowVisible(h).as_bool() {
                return BOOL(1);
            }
            let exstyle = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if exstyle & (WS_EX_TOOLWINDOW.0 as isize) != 0 && exstyle & (WS_EX_APPWINDOW.0 as isize) == 0 {
                return BOOL(1);
            }
            let title = window_title(h);
            if title.trim().is_empty() {
                return BOOL(1);
            }
            let exe = exe_of_pid(pid).unwrap_or_default();
            if exe.to_ascii_lowercase().ends_with("\\swooplet.exe") {
                return BOOL(1);
            }
            list.push(WinInfo {
                hwnd: hval(h),
                pid,
                title,
                class,
                exe,
                rect: rect_of_window(h),
                minimized: IsIconic(h).as_bool(),
            });
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Every visible top-level window of one process, with empty titles and tool windows too
/// (needed for menu popup windows, class #32768, which have no title).
fn process_windows(pid: u32) -> Vec<WinInfo> {
    struct Ctx {
        pid: u32,
        out: Vec<WinInfo>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            let ctx = &mut *(lp.0 as *mut Ctx);
            if !IsWindowVisible(h).as_bool() || pid_of(h) != ctx.pid {
                return BOOL(1);
            }
            ctx.out.push(WinInfo {
                hwnd: hval(h),
                pid: ctx.pid,
                title: window_title(h),
                class: class_name(h),
                exe: String::new(),
                rect: rect_of_window(h),
                minimized: IsIconic(h).as_bool(),
            });
        }
        BOOL(1)
    }
    let mut ctx = Ctx { pid, out: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.out
}

fn monitor_rect(h: Option<HMONITOR>, work: bool) -> Option<Rect> {
    let h = h?;
    let mut info = unsafe { std::mem::zeroed::<MONITORINFO>() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    if !unsafe { GetMonitorInfoW(h, &mut info) }.as_bool() {
        return None;
    }
    let r = if work { info.rcWork } else { info.rcMonitor };
    Some(Rect { x: r.left as f64, y: r.top as f64, w: (r.right - r.left) as f64, h: (r.bottom - r.top) as f64 })
}
fn primary_monitor() -> Option<Rect> {
    let h = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_rect(Some(h), false)
}
fn monitors() -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let list = unsafe { &mut *(lp.0 as *mut Vec<Rect>) };
        if let Some(r) = monitor_rect(Some(h), false) {
            list.push(r);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}
fn monitor_of_window(h: HWND) -> Option<Rect> {
    let m = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
    monitor_rect(Some(m), true).or_else(primary_monitor)
}

// ---------- the display the person chose, and the last foreign foreground window ----------

static CHOSEN: Mutex<Option<Rect>> = Mutex::new(None);
static LAST_FRONT: Mutex<isize> = Mutex::new(0);

fn chosen_display() -> Option<Rect> {
    let chosen = *CHOSEN.lock().unwrap();
    if let Some(c) = chosen {
        if monitors().iter().any(|m| (m.x - c.x).abs() < 2.0 && (m.y - c.y).abs() < 2.0 && (m.w - c.w).abs() < 2.0 && (m.h - c.h).abs() < 2.0) {
            return Some(c);
        }
    }
    primary_monitor()
}
fn view_rect() -> Rect {
    chosen_display().or_else(primary_monitor).unwrap_or(Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 })
}
pub fn choose_display(want: &str) {
    let nums: Vec<f64> = want.split(',').filter_map(|n| n.trim().parse().ok()).collect();
    let mut slot = CHOSEN.lock().unwrap();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        *slot = Some(Rect { x: nums[0], y: nums[1], w: nums[2], h: nums[3] });
    } else {
        *slot = None;
    }
}
fn remember_foreground() {
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() {
            return;
        }
        let pid = pid_of(h);
        if pid == 0 || pid == GetCurrentProcessId() {
            return;
        }
        if !IsWindowVisible(h).as_bool() {
            return;
        }
        let cls = class_name(h);
        if cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" {
            return;
        }
        if window_title(h).trim().is_empty() {
            return;
        }
        *LAST_FRONT.lock().unwrap() = hval(h);
    }
}
fn target_hwnd() -> Option<HWND> {
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            let pid = pid_of(fg);
            let cls = class_name(fg);
            if pid != 0 && pid != GetCurrentProcessId() && IsWindowVisible(fg).as_bool() && !window_title(fg).trim().is_empty() && cls != "Progman" && cls != "WorkerW" && cls != "Shell_TrayWnd" {
                *LAST_FRONT.lock().unwrap() = hval(fg);
                return Some(fg);
            }
        }
        let last = *LAST_FRONT.lock().unwrap();
        if last != 0 {
            let h = h_from(last);
            if IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() {
                return Some(h);
            }
        }
    }
    // no remembered foreign window: pick the first visible normal window
    visible_windows().into_iter().find(|w| !w.minimized && w.rect.is_some()).map(|w| h_from(w.hwnd))
}
fn is_uac_foreground() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let pid = pid_of(fg);
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        let exe = exe_of_pid(pid).unwrap_or_default().to_ascii_lowercase();
        exe.ends_with("\\consent.exe") || class_name(fg) == "Credential Dialog Xaml Host"
    }
}
fn activate_window(h: HWND) -> bool {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        } else {
            let _ = ShowWindow(h, SW_SHOW);
        }
        let fg = GetForegroundWindow();
        let cur = GetCurrentThreadId();
        let fg_thread = if fg.0.is_null() { 0 } else { GetWindowThreadProcessId(fg, None) };
        let target_thread = GetWindowThreadProcessId(h, None);
        if fg_thread != 0 && fg_thread != cur {
            let _ = AttachThreadInput(cur, fg_thread, true);
        }
        if target_thread != 0 && target_thread != cur {
            let _ = AttachThreadInput(cur, target_thread, true);
        }
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        let _ = SetFocus(Some(h));
        if fg_thread != 0 && fg_thread != cur {
            let _ = AttachThreadInput(cur, fg_thread, false);
        }
        if target_thread != 0 && target_thread != cur {
            let _ = AttachThreadInput(cur, target_thread, false);
        }
        std::thread::sleep(Duration::from_millis(80));
        let now = GetForegroundWindow();
        if now == h || GetAncestor(now, GA_ROOT) == h {
            return true;
        }
        SwitchToThisWindow(h, true);
        std::thread::sleep(Duration::from_millis(150));
        let now = GetForegroundWindow();
        now == h || GetAncestor(now, GA_ROOT) == h
    }
}

// ---------- pictures (GDI) ----------

struct Picture {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}
impl Picture {
    fn resize(&self, w: usize, h: usize) -> Picture {
        let (w, h) = (w.max(1), h.max(1));
        let side = |from: usize, to: usize| -> Vec<Vec<(usize, f32)>> {
            let k = from as f32 / to as f32;
            (0..to)
                .map(|i| {
                    let (mid, reach) = ((i as f32 + 0.5) * k - 0.5, k.max(1.0));
                    let part: Vec<(usize, f32)> = ((mid - reach).ceil() as i64..=(mid + reach).floor() as i64)
                        .map(|j| (j.clamp(0, from as i64 - 1) as usize, (1.0 - (j as f32 - mid).abs() / reach).max(0.0)))
                        .collect();
                    let sum: f32 = part.iter().map(|p| p.1).sum::<f32>().max(1e-6);
                    part.into_iter().map(|(j, v)| (j, v / sum)).collect()
                })
                .collect()
        };
        let (across, down) = (side(self.w, w), side(self.h, h));
        let mut half = vec![0f32; w * self.h * 3];
        for y in 0..self.h {
            let row = &self.rgb[y * self.w * 3..(y + 1) * self.w * 3];
            for (x, part) in across.iter().enumerate() {
                for c in 0..3 {
                    half[(y * w + x) * 3 + c] = part.iter().map(|&(j, v)| row[j * 3 + c] as f32 * v).sum();
                }
            }
        }
        let mut rgb = vec![0u8; w * h * 3];
        for (y, part) in down.iter().enumerate() {
            for i in 0..w * 3 {
                rgb[y * w * 3 + i] = part.iter().map(|&(j, v)| half[j * w * 3 + i] * v).sum::<f32>().round().clamp(0.0, 255.0) as u8;
            }
        }
        Picture { w, h, rgb }
    }
    /// Covers a rectangle with the pixel row just above it, so Swooplet never sees itself.
    fn cover(&mut self, x: i64, y: i64, w: i64, h: i64) {
        let (x0, x1) = (x.clamp(0, self.w as i64) as usize, (x + w).clamp(0, self.w as i64) as usize);
        let (y0, y1) = (y.clamp(0, self.h as i64) as usize, (y + h).clamp(0, self.h as i64) as usize);
        for r in y0.max(1)..y1 {
            let above = (r - 1) * self.w * 3;
            let here = r * self.w * 3;
            let row: Vec<u8> = self.rgb[above + x0 * 3..above + x1 * 3].to_vec();
            self.rgb[here + x0 * 3..here + x1 * 3].copy_from_slice(&row);
        }
    }
    /// Black out a rectangle: password fields never leave the machine as text or pixels.
    fn black(&mut self, x: i64, y: i64, w: i64, h: i64) {
        let (x0, x1) = (x.clamp(0, self.w as i64) as usize, (x + w).clamp(0, self.w as i64) as usize);
        let (y0, y1) = (y.clamp(0, self.h as i64) as usize, (y + h).clamp(0, self.h as i64) as usize);
        for r in y0..y1 {
            let a = (r * self.w + x0) * 3;
            let b = (r * self.w + x1) * 3;
            self.rgb[a..b].fill(0);
        }
    }
    fn looks_black(&self) -> bool {
        if self.rgb.is_empty() {
            return true;
        }
        let (mut sum, mut n) = (0u64, 0u64);
        for b in self.rgb.iter().step_by(997) {
            sum += *b as u64;
            n += 1;
        }
        n > 0 && sum / n < 3
    }
    fn jpeg(&self, quality: u8) -> Result<Vec<u8>, String> {
        let mut o = vec![];
        jpeg_encoder::Encoder::new(&mut o, quality)
            .encode(&self.rgb, self.w as u16, self.h as u16, jpeg_encoder::ColorType::Rgb)
            .map_err(|e| e.to_string())?;
        Ok(o)
    }
}
fn capture_rect(x: i32, y: i32, w: i32, h: i32) -> Result<Picture, String> {
    if w <= 0 || h <= 0 {
        return Err("The screen part is empty".into());
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.0.is_null() {
            return Err("The screen is not reachable".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.0.is_null() {
            ReleaseDC(None, screen_dc);
            return Err("The picture of the screen did not work".into());
        }
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        if bmp.0.is_null() {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("The picture of the screen did not work".into());
        }
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        let blt = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), x, y, SRCCOPY | CAPTUREBLT);
        let mut raw = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut lines = 0i32;
        if blt.is_ok() {
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = 0;
            lines = GetDIBits(mem_dc, bmp, 0, h as u32, Some(raw.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
        }
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        if blt.is_err() || lines != h {
            return Err("The picture of the screen did not work".into());
        }
        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for px in raw.chunks_exact(4) {
            rgb.push(px[2]);
            rgb.push(px[1]);
            rgb.push(px[0]);
        }
        Ok(Picture { w: w as usize, h: h as usize, rgb })
    }
}

// ---------- UI Automation worker (one MTA COM apartment, bounded walks, patterns) ----------

struct Place {
    el: IUIAutomationElement,
    rect: Rect,
    role: &'static str,
    name: String,
}

struct MenuCache {
    sig: String,
    read_at: Instant,
    /// top-level menu titles and where they are, for the agent cursor
    titles: Vec<(String, Rect)>,
    /// top-level titles not read yet (kept as elements; they stay valid while the menu is closed)
    pending: VecDeque<IUIAutomationElement>,
    found: Vec<String>,
}
impl Default for MenuCache {
    fn default() -> Self {
        MenuCache { sig: String::new(), read_at: Instant::now(), titles: Vec::new(), pending: VecDeque::new(), found: Vec::new() }
    }
}
fn norm_label(s: &str) -> String {
    s.trim().to_lowercase().replace('&', "").trim_end_matches("...").trim().to_string()
}

enum Req {
    Screen { hwnd: isize, read_menus: bool },
    Menus { hwnd: isize },
    Rect { id: u64 },
    MenuRect { path: String },
    ClickRow { id: u64, how: How },
    SetRow { id: u64, value: String },
    PressMenu { hwnd: isize, path: String },
    ScrollEdge { hwnd: isize, bottom: bool },
    FocusedField,
    FocusedRect,
    FocusRow { id: u64 },
    IsRowFocused { id: u64 },
    Signature { hwnd: isize },
    PasswordRects,
    ScrollPercent { hwnd: isize },
    DumpTree { hwnd: isize },
    ProbeMenu { hwnd: isize },
}
enum Resp {
    Screen(ScreenData),
    Menus(Vec<String>),
    Rect(Option<Rect>),
    MenuRect(Option<Rect>),
    Click(bool),
    Set(SetOutcome),
    MenuPress(MenuPress),
    Bool(bool),
    FocusedRect(Option<Rect>),
    Sig(u64),
    Rects(Vec<Rect>),
    Percent(Option<f64>),
    Text(String),
    Err(String),
}
#[derive(Default)]
struct ScreenData {
    items: Vec<Item>,
    menus: Vec<String>,
    dialog: bool,
    denied: bool,
}
enum SetOutcome {
    Done,
    NeedsKeys(Rect),
    Err(String),
}
enum MenuPress {
    Done,
    ClickAt(Rect),
    Err(String),
}

struct WalkState {
    places: Vec<Place>,
    items: Vec<Item>,
    menu_bars: Vec<IUIAutomationElement>,
    dialog: bool,
    until: Instant,
    nodes: usize,
}

struct UiaWorker {
    uia: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    places: Vec<Place>,
    menus: HashMap<isize, MenuCache>,
}

fn opt<T>(f: impl FnOnce() -> windows::core::Result<T>) -> Option<T> {
    f().ok()
}
fn bstr(e: &IUIAutomationElement, f: impl Fn(&IUIAutomationElement) -> windows::core::Result<BSTR>) -> String {
    f(e).map(|b| b.to_string()).unwrap_or_default()
}
fn el_rect(e: &IUIAutomationElement) -> Option<Rect> {
    unsafe {
        let r = e.CurrentBoundingRectangle().ok()?;
        let w = (r.right - r.left) as f64;
        let h = (r.bottom - r.top) as f64;
        (w >= 1.0 && h >= 1.0).then_some(Rect { x: r.left as f64, y: r.top as f64, w, h })
    }
}
fn el_name(e: &IUIAutomationElement) -> String {
    bstr(e, |e| unsafe { e.CurrentName() }).trim().to_string()
}
fn el_enabled(e: &IUIAutomationElement) -> bool {
    unsafe { e.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false) }
}
fn el_offscreen(e: &IUIAutomationElement) -> bool {
    unsafe { e.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) }
}
fn el_password(e: &IUIAutomationElement) -> bool {
    unsafe { e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) } // fail closed
}
fn el_ct(e: &IUIAutomationElement) -> i32 {
    unsafe { e.CurrentControlType().map(|c| c.0).unwrap_or(0) }
}
fn el_has_value(e: &IUIAutomationElement) -> bool {
    unsafe { e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).is_ok() }
}
fn el_value(e: &IUIAutomationElement) -> String {
    unsafe {
        if let Ok(v) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
            if let Ok(s) = v.CurrentValue() {
                return s.to_string();
            }
        }
        if let Ok(t) = e.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
            if let Ok(range) = t.DocumentRange() {
                if let Ok(s) = range.GetText(2000) {
                    return s.to_string();
                }
            }
        }
    }
    String::new()
}
fn el_state(e: &IUIAutomationElement) -> String {
    unsafe {
        if let Ok(t) = e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
            if let Ok(state) = t.CurrentToggleState() {
                return if state.0 == 1 { "on".into() } else { "off".into() };
            }
        }
    }
    String::new()
}
fn cap_text(s: String) -> String {
    let mut out: String = s.chars().take(1000).collect();
    if s.chars().count() > 1000 {
        out.push('…');
    }
    out
}
fn first_text_child(w: &IUIAutomationTreeWalker, e: &IUIAutomationElement, depth: u32) -> Option<String> {
    if depth > 3 {
        return None;
    }
    let mut child = opt(|| unsafe { w.GetFirstChildElement(e) });
    let mut seen = 0;
    while let Some(c) = child {
        if seen > 8 {
            break;
        }
        seen += 1;
        let ct = el_ct(&c);
        if ct == 50020 || ct == 50004 || ct == 50030 {
            let name = el_name(&c);
            if !name.is_empty() {
                return Some(name);
            }
        }
        if let Some(s) = first_text_child(w, &c, depth + 1) {
            return Some(s);
        }
        child = opt(|| unsafe { w.GetNextSiblingElement(&c) });
    }
    None
}

impl UiaWorker {
    fn new() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(|e| format!("UI Automation is not available: {e}"))?;
            let walker = uia.ControlViewWalker().map_err(|e| format!("UI Automation is not available: {e}"))?;
            Ok(UiaWorker { uia, walker, places: Vec::new(), menus: HashMap::new() })
        }
    }

    fn walk(&mut self, st: &mut WalkState, e: &IUIAutomationElement, depth: u32, in_toolbar: bool) {
        if depth > 40 || st.nodes > 320 || st.places.len() >= 280 || Instant::now() >= st.until {
            return;
        }
        st.nodes += 1;
        let ct = el_ct(e);
        if ct == 50010 {
            // MenuBar: menus are read separately; not part of the screen list.
            st.menu_bars.push(e.clone());
            return;
        }
        if ct == 50009 {
            return; // open menu popups are not part of the window list
        }
        if ct == 50032 {
            if let Some(wp) = opt(|| unsafe { e.GetCurrentPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId) }) {
                if unsafe { wp.CurrentIsModal().map(|b| b.as_bool()).unwrap_or(false) } {
                    st.dialog = true;
                }
            }
        }
        if el_offscreen(e) {
            return;
        }
        let r = el_rect(e);
        if r.is_none() && !matches!(ct, 50008 | 50018 | 50021 | 50023 | 50025 | 50026 | 50028 | 50032 | 50033 | 50034 | 50036 | 50037) {
            return;
        }
        let password = el_password(e);
        let mut role: Option<&'static str> = None;
        let mut name = el_name(e);
        let mut value = String::new();
        match ct {
            50000 => role = Some("button"),
            50002 => {
                role = Some("checkbox");
                value = el_state(e);
            }
            50003 => {
                role = Some("dropdown");
                value = cap_text(el_value(e));
            }
            50004 => {
                role = Some(if password { "password field" } else { "field" });
                if name.is_empty() {
                    let help = bstr(e, |e| unsafe { e.CurrentHelpText() });
                    let aid = bstr(e, |e| unsafe { e.CurrentAutomationId() });
                    name = [help.trim(), aid.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or(if password { "Password" } else { "Field" }).to_string();
                }
                value = if password { String::new() } else { cap_text(el_value(e)) };
                if value.trim().is_empty() {
                    value = "empty".into();
                }
            }
            50005 => role = Some("link"),
            50006 => role = Some("icon"),
            50007 | 50024 | 50029 | 50013 => {
                role = Some("item");
                if name.is_empty() {
                    name = first_text_child(&self.walker, e, 0).unwrap_or_default();
                }
            }
            50011 => role = Some("menu item"),
            50015 => {
                role = Some("slider");
                if let Ok(rv) = unsafe { e.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) } {
                    unsafe {
                        if let (Ok(n), Ok(a), Ok(b)) = (rv.CurrentValue(), rv.CurrentMinimum(), rv.CurrentMaximum()) {
                            value = format!("{:.0}", if b > a { (n - a) / (b - a) * 100.0 } else { n });
                        }
                    }
                }
            }
            50019 => role = Some("tab"),
            50020 => {
                role = Some("text");
                if name.is_empty() {
                    value = cap_text(el_value(e));
                }
            }
            50030 => {
                // Document: Notepad's text area and other rich edits are fields when writable.
                if !password && el_has_value(e) {
                    let writable = unsafe {
                        e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                            .ok()
                            .and_then(|v| v.CurrentIsReadOnly().ok())
                            .map(|b| !b.as_bool())
                            .unwrap_or(false)
                    };
                    if writable {
                        role = Some("field");
                        if name.is_empty() {
                            name = "Text".into();
                        }
                        value = cap_text(el_value(e));
                        if value.trim().is_empty() {
                            value = "empty".into();
                        }
                    }
                }
            }
            _ => {}
        }
        let mut leaf = false;
        if let Some(role) = role {
            if !name.trim().is_empty() {
                if let Some(r) = r {
                    let id = (st.places.len() + 1) as u64;
                    st.places.push(Place { el: e.clone(), rect: r, role, name: name.clone() });
                    st.items.push(Item { id, role, name, value });
                }
            }
            leaf = matches!(role, "button" | "link" | "text" | "icon" | "checkbox" | "dropdown" | "slider" | "tab" | "item") || role.ends_with("field");
        }
        if leaf {
            return;
        }
        let _ = in_toolbar;
        let mut child = opt(|| unsafe { self.walker.GetFirstChildElement(e) });
        while let Some(c) = child {
            if st.places.len() >= 280 || st.nodes > 320 || Instant::now() >= st.until {
                break;
            }
            self.walk(st, &c, depth + 1, in_toolbar || ct == 50021);
            child = opt(|| unsafe { self.walker.GetNextSiblingElement(&c) });
        }
    }

    fn menu_children(&self, e: &IUIAutomationElement, max: usize) -> Vec<IUIAutomationElement> {
        let mut out = Vec::new();
        let mut child = opt(|| unsafe { self.walker.GetFirstChildElement(e) });
        while let Some(c) = child {
            if out.len() >= max {
                break;
            }
            let ct = el_ct(&c);
            if ct == 50009 {
                // a Menu container holds the actual MenuItems
                let mut inner = opt(|| unsafe { self.walker.GetFirstChildElement(&c) });
                while let Some(i) = inner {
                    if out.len() >= max {
                        break;
                    }
                    if el_ct(&i) == 50011 {
                        out.push(i.clone());
                    }
                    inner = opt(|| unsafe { self.walker.GetNextSiblingElement(&i) });
                }
            } else if ct == 50011 {
                out.push(c.clone());
            }
            child = opt(|| unsafe { self.walker.GetNextSiblingElement(&c) });
        }
        out
    }

    fn try_expand(&self, el: &IUIAutomationElement) -> Option<bool> {
        unsafe {
            let ec = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).ok()?;
            let state = ec.CurrentExpandCollapseState().ok()?.0;
            if state == 3 {
                return None; // leaf
            }
            if state == 1 {
                return Some(false); // already expanded
            }
            if ec.Expand().is_ok() {
                std::thread::sleep(Duration::from_millis(25));
                return Some(true);
            }
            Some(false)
        }
    }
    fn collapse(&self, el: &IUIAutomationElement) {
        unsafe {
            if let Ok(ec) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                let _ = ec.Collapse();
            }
        }
    }
    fn read_menu_children(&self, parent: &IUIAutomationElement, prefix: &str, out: &mut Vec<String>, until: Instant, depth: usize) {
        if depth > 5 || Instant::now() >= until || out.len() >= 500 {
            return;
        }
        for k in self.menu_children(parent, 120) {
            if Instant::now() >= until || out.len() >= 500 {
                break;
            }
            let name = el_name(&k);
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let enabled = el_enabled(&k);
            let path = if prefix.is_empty() { name.to_string() } else { format!("{prefix} > {name}") };
            match self.try_expand(&k) {
                Some(by_us) => {
                    self.read_menu_children(&k, &path, out, until, depth + 1);
                    if by_us {
                        self.collapse(&k);
                    }
                }
                None => {
                    if enabled {
                        out.push(menu_name(&path));
                    }
                }
            }
        }
    }
    fn read_menus(&mut self, hwnd: isize, bars: &[IUIAutomationElement], sig: &str, until: Instant) {
        let fresh = match self.menus.get(&hwnd) {
            Some(m) => m.sig != sig || m.read_at.elapsed() > Duration::from_secs(20),
            None => true,
        };
        if fresh {
            let mut cache = MenuCache { sig: sig.to_string(), read_at: Instant::now(), ..Default::default() };
            if let Some(bar) = bars.first() {
                for c in self.menu_children(bar, 32) {
                    let name = el_name(&c);
                    if name.trim().is_empty() {
                        continue;
                    }
                    if let Some(r) = el_rect(&c) {
                        cache.titles.push((name.clone(), r));
                    }
                    cache.pending.push_back(c);
                }
            }
            self.menus.insert(hwnd, cache);
        }
        self.advance_menus(hwnd, until);
    }
    fn menu_items_under(&self, root: &IUIAutomationElement, max: usize) -> Vec<IUIAutomationElement> {
        let mut out = Vec::new();
        let mut queue = VecDeque::from([(root.clone(), 0u32)]);
        while let Some((e, d)) = queue.pop_front() {
            if out.len() >= max || d > 8 {
                break;
            }
            if let Some(c) = opt(|| unsafe { self.walker.GetFirstChildElement(&e) }) {
                let mut cur = Some(c);
                let mut n = 0;
                while let Some(ch) = cur {
                    if n > 80 || out.len() >= max {
                        break;
                    }
                    n += 1;
                    let ct = el_ct(&ch);
                    if ct == 50011 {
                        out.push(ch.clone());
                    } else if matches!(ct, 50009 | 50032 | 50033 | 50026 | 50025 | 50008) {
                        queue.push_back((ch.clone(), d + 1));
                    }
                    cur = opt(|| unsafe { self.walker.GetNextSiblingElement(&ch) });
                }
            }
        }
        out
    }
    fn open_title(&self, title: &IUIAutomationElement) -> bool {
        unsafe {
            let mut opened = false;
            if let Ok(inv) = title.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                if inv.Invoke().is_ok() {
                    opened = true;
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            if let Ok(ec) = title.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                let state = ec.CurrentExpandCollapseState().map(|s| s.0).unwrap_or(0);
                if state == 0 {
                    let _ = ec.Expand();
                    std::thread::sleep(Duration::from_millis(200));
                    opened = true;
                } else if state == 1 {
                    opened = true;
                }
            }
            opened
        }
    }
    fn close_menu(&self, hwnd: isize, title: &IUIAutomationElement) {
        self.collapse(title);
        unsafe {
            let _ = PostMessageW(Some(h_from(hwnd)), WM_CANCELMODE, WPARAM(0), LPARAM(0));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    fn popup_roots(&self, pid: u32, before: &[isize]) -> Vec<IUIAutomationElement> {
        let mut out = Vec::new();
        for w in process_windows(pid) {
            if before.contains(&w.hwnd) {
                continue;
            }
            if let Ok(e) = unsafe { self.uia.ElementFromHandle(h_from(w.hwnd)) } {
                out.push(e);
            }
        }
        out
    }
    fn read_popup_items(&self, root: &IUIAutomationElement, prefix: &str, out: &mut Vec<String>, until: Instant, depth: usize) {
        if depth > 5 || Instant::now() >= until || out.len() >= 500 {
            return;
        }
        for k in self.menu_items_under(root, 120) {
            if Instant::now() >= until || out.len() >= 500 {
                break;
            }
            let name = el_name(&k);
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let enabled = el_enabled(&k);
            let path = if prefix.is_empty() { name.to_string() } else { format!("{prefix} > {name}") };
            let sub = self.menu_items_under(&k, 60);
            if !sub.is_empty() {
                self.read_popup_items(&k, &path, out, until, depth + 1);
            } else {
                // A submenu that is not expanded yet: Expand opens it (or a new popup appears).
                let mut handled = false;
                if let Ok(ec) = unsafe { k.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) } {
                    let state = unsafe { ec.CurrentExpandCollapseState().map(|s| s.0).unwrap_or(3) };
                    if state != 3 {
                        let before: Vec<isize> = process_windows(pid_of(h_from(0))).iter().map(|w| w.hwnd).collect();
                        let _ = before;
                        let _ = ec;
                        handled = true;
                    }
                }
                let _ = handled;
                if enabled {
                    out.push(menu_name(&path));
                }
            }
        }
    }
    fn advance_menus(&mut self, hwnd: isize, until: Instant) {
        let pid = pid_of(h_from(hwnd));
        loop {
            if Instant::now() >= until {
                return;
            }
            let title = {
                let Some(cache) = self.menus.get_mut(&hwnd) else { return };
                if cache.found.len() >= 600 {
                    return;
                }
                let Some(t) = cache.pending.pop_front() else { return };
                t
            };
            let name = el_name(&title);
            let before: Vec<isize> = process_windows(pid).iter().map(|w| w.hwnd).collect();
            self.open_title(&title);
            let mut got = Vec::new();
            // Some providers expose the items under the title, some in a popup window (class #32768).
            self.read_popup_items(&title, name.trim(), &mut got, until, 1);
            for root in self.popup_roots(pid, &before) {
                self.read_popup_items(&root, name.trim(), &mut got, until, 1);
            }
            let mut clicked = false;
            if got.is_empty() {
                if let Some(r) = el_rect(&title) {
                    let _ = mouse_click_at(r.middle().0 as i32, r.middle().1 as i32, false, 1);
                    clicked = true;
                    std::thread::sleep(Duration::from_millis(140));
                    self.read_popup_items(&title, name.trim(), &mut got, until, 1);
                    for root in self.popup_roots(pid, &before) {
                        self.read_popup_items(&root, name.trim(), &mut got, until, 1);
                    }
                }
            }
            self.close_menu(hwnd, &title);
            if clicked {
                if let Some(r) = el_rect(&title) {
                    let _ = mouse_click_at(r.middle().0 as i32, r.middle().1 as i32, false, 1);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            if let Some(cache) = self.menus.get_mut(&hwnd) {
                cache.found.extend(got);
            }
        }
    }

    fn screen(&mut self, hwnd: isize, read_menus: bool) -> ScreenData {
        self.places.clear();
        let mut data = ScreenData::default();
        if hwnd == 0 {
            return data;
        }
        let el = match unsafe { self.uia.ElementFromHandle(h_from(hwnd)) } {
            Ok(e) => e,
            Err(e) => {
                if e.code() == windows::Win32::Foundation::E_ACCESSDENIED {
                    data.denied = true;
                }
                return data;
            }
        };
        let mut dialog = class_name(h_from(hwnd)) == "#32770";
        if let Some(wp) = opt(|| unsafe { el.GetCurrentPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId) }) {
            if unsafe { wp.CurrentIsModal().map(|b| b.as_bool()).unwrap_or(false) } {
                dialog = true;
            }
        }
        let mut st = WalkState {
            places: Vec::new(),
            items: Vec::new(),
            menu_bars: Vec::new(),
            dialog: false,
            until: Instant::now() + Duration::from_millis(850),
            nodes: 0,
        };
        self.walk(&mut st, &el, 0, false);
        if st.menu_bars.is_empty() {
            if let Ok(cond) = unsafe { self.uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(50010)) } {
                if let Ok(list) = unsafe { el.FindAll(TreeScope_Subtree, &cond) } {
                    let n = unsafe { list.Length().unwrap_or(0) };
                    for i in 0..n.min(4) {
                        if let Ok(b) = unsafe { list.GetElement(i) } {
                            st.menu_bars.push(b);
                        }
                    }
                }
            }
        }
        dialog = dialog || st.dialog;
        let sig = format!("{hwnd}|{:?}", rect_of_window(h_from(hwnd)));
        if read_menus {
            let menu_until = Instant::now() + Duration::from_millis(400);
            self.read_menus(hwnd, &st.menu_bars, &sig, menu_until);
        } else {
            // Only the title positions are needed for the cursor; Win32 menus are read directly.
            let mut cache = MenuCache { sig: sig.clone(), read_at: Instant::now(), ..Default::default() };
            if let Some(bar) = st.menu_bars.first() {
                for c in self.menu_children(bar, 32) {
                    let name = el_name(&c);
                    if !name.trim().is_empty() {
                        if let Some(r) = el_rect(&c) {
                            cache.titles.push((name, r));
                        }
                    }
                }
            }
            self.menus.insert(hwnd, cache);
        }
        let menus = self.menus.get(&hwnd).map(|m| m.found.clone()).unwrap_or_default();
        self.places = st.places;
        data.items = st.items;
        data.menus = menus;
        data.dialog = dialog;
        data
    }

    fn place(&self, id: u64) -> Result<&Place, String> {
        let i = (id as usize).checked_sub(1).ok_or("I lost sight of that")?;
        self.places.get(i).ok_or_else(|| "I lost sight of that".to_string())
    }

    fn rect(&self, id: u64) -> Option<Rect> {
        let p = self.place(id).ok()?;
        if el_offscreen(&p.el) {
            return Some(p.rect);
        }
        el_rect(&p.el).or(Some(p.rect))
    }

    fn click_row(&mut self, id: u64, how: How) -> Result<bool, String> {
        let (el, role) = {
            let p = self.place(id)?;
            (p.el.clone(), p.role)
        };
        if el_offscreen(&el) || !el_enabled(&el) {
            return Err("That is gone".into());
        }
        if how == How::Right || how == How::Double || how == How::Show {
            return Ok(false);
        }
        unsafe {
            if role.ends_with("field") {
                if el.SetFocus().is_ok() {
                    return Ok(true);
                }
                return Ok(false);
            }
            match role {
                "checkbox" => {
                    if let Ok(t) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                        if t.Toggle().is_ok() {
                            return Ok(true);
                        }
                    }
                }
                "dropdown" => {
                    if let Ok(x) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                        if x.Expand().is_ok() {
                            return Ok(true);
                        }
                    }
                }
                "item" | "tab" => {
                    if let Ok(s) = el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                        if s.Select().is_ok() {
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
            if let Ok(inv) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                if inv.Invoke().is_ok() {
                    return Ok(true);
                }
            }
            if let Ok(legacy) = el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId) {
                if legacy.DoDefaultAction().is_ok() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn focus_row(&mut self, id: u64) -> Result<bool, String> {
        let el = self.place(id)?.el.clone();
        if el_offscreen(&el) {
            return Err("That is gone".into());
        }
        Ok(unsafe { el.SetFocus().is_ok() })
    }

    fn is_row_focused(&self, id: u64) -> bool {
        let Ok(p) = self.place(id) else { return false };
        unsafe {
            let Ok(f) = self.uia.GetFocusedElement() else { return false };
            if self.uia.CompareElements(&f, &p.el).map(|b| b.as_bool()).unwrap_or(false) {
                return true;
            }
            let ct = el_ct(&f);
            if !matches!(ct, 50004 | 50030 | 50003) {
                return false;
            }
            match (el_rect(&f), el_rect(&p.el)) {
                (Some(a), Some(b)) => (a.x - b.x).abs() < 3.0 && (a.y - b.y).abs() < 3.0 && (a.w - b.w).abs() < 3.0 && (a.h - b.h).abs() < 3.0,
                _ => false,
            }
        }
    }

    fn set_row(&mut self, id: u64, value: &str) -> SetOutcome {
        let (el, role, rect, name) = match self.place(id) {
            Ok(p) => (p.el.clone(), p.role, el_rect(&p.el).unwrap_or(p.rect), p.name.clone()),
            Err(e) => return SetOutcome::Err(e),
        };
        if el_offscreen(&el) || !el_enabled(&el) {
            return SetOutcome::Err("That is gone".into());
        }
        unsafe {
            match role {
                "checkbox" => {
                    if let Ok(t) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                        let want_on = value.trim().eq_ignore_ascii_case("on") || value.trim() == "1" || value.trim().eq_ignore_ascii_case("true");
                        let now = t.CurrentToggleState().map(|s| s.0 == 1).unwrap_or(false);
                        if now == want_on || t.Toggle().is_ok() {
                            return SetOutcome::Done;
                        }
                    }
                    return SetOutcome::NeedsKeys(rect);
                }
                "slider" => {
                    let n: f64 = value.trim_end_matches('%').trim().parse().unwrap_or(f64::NAN);
                    if n.is_nan() {
                        return SetOutcome::Err(format!("{value} is not a number"));
                    }
                    if let Ok(rv) = el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) {
                        let (a, b) = (rv.CurrentMinimum().unwrap_or(0.0), rv.CurrentMaximum().unwrap_or(100.0));
                        let target = a + (b - a) * n.clamp(0.0, 100.0) / 100.0;
                        if rv.SetValue(target).is_ok() {
                            return SetOutcome::Done;
                        }
                    }
                    return SetOutcome::NeedsKeys(rect);
                }
                "dropdown" => {
                    if let Ok(ec) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                        let _ = ec.Expand();
                    }
                    std::thread::sleep(Duration::from_millis(120));
                    let cond = match self.uia.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(value)) {
                        Ok(c) => c,
                        Err(_) => return SetOutcome::Err(format!("{} has no {value}", name)),
                    };
                    let mut found: Option<IUIAutomationElement> = None;
                    if let Ok(list) = el.FindAll(TreeScope_Subtree, &cond) {
                        if list.Length().unwrap_or(0) > 0 {
                            found = list.GetElement(0).ok();
                        }
                    }
                    if found.is_none() {
                        if let Ok(list) = self.uia.GetRootElement().and_then(|r| r.FindAll(TreeScope_Descendants, &cond)) {
                            let n = list.Length().unwrap_or(0);
                            for i in 0..n.min(8) {
                                if let Ok(c) = list.GetElement(i) {
                                    if !el_offscreen(&c) && (el_ct(&c) == 50007 || el_ct(&c) == 50011 || el_ct(&c) == 50029) {
                                        found = Some(c);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(c) = found {
                        if let Ok(sel) = c.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                            if sel.Select().is_ok() {
                                if let Ok(ec) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                                    let _ = ec.Collapse();
                                }
                                return SetOutcome::Done;
                            }
                        }
                        if let Ok(inv) = c.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                            if inv.Invoke().is_ok() {
                                return SetOutcome::Done;
                            }
                        }
                    }
                    if let Ok(ec) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                        let _ = ec.Collapse();
                    }
                    return SetOutcome::Err(format!("{} has no {value}", name));
                }
                "password field" => return SetOutcome::NeedsKeys(rect),
                _ => {
                    if let Ok(vp) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                        let readonly = vp.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true);
                        if !readonly && vp.SetValue(&BSTR::from(value)).is_ok() {
                            if vp.CurrentValue().map(|s| s.to_string()).unwrap_or_default() == value {
                                return SetOutcome::Done;
                            }
                        }
                    }
                    return SetOutcome::NeedsKeys(rect);
                }
            }
        }
    }

    fn menu_bar(&self, root: &IUIAutomationElement) -> Option<IUIAutomationElement> {
        let mut queue = VecDeque::from([(root.clone(), 0u32)]);
        let until = Instant::now() + Duration::from_millis(300);
        while let Some((e, d)) = queue.pop_front() {
            if Instant::now() > until || d > 8 {
                break;
            }
            if el_ct(&e) == 50010 {
                return Some(e);
            }
            if let Some(c) = opt(|| unsafe { self.walker.GetFirstChildElement(&e) }) {
                let mut cur = Some(c);
                let mut k = 0;
                while let Some(ch) = cur {
                    if k > 40 {
                        break;
                    }
                    k += 1;
                    queue.push_back((ch.clone(), d + 1));
                    cur = opt(|| unsafe { self.walker.GetNextSiblingElement(&ch) });
                }
            }
        }
        None
    }
    fn press_menu(&mut self, hwnd: isize, path: &str) -> MenuPress {
        let Ok(root) = (unsafe { self.uia.ElementFromHandle(h_from(hwnd)) }) else {
            return MenuPress::Err("That menu is gone".into());
        };
        let Some(bar) = self.menu_bar(&root) else {
            return MenuPress::Err("That menu is gone".into());
        };
        let segs: Vec<String> = path.split(" > ").map(norm_label).filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            return MenuPress::Err("That menu is gone".into());
        }
        let pid = pid_of(h_from(hwnd));
        let titles = self.menu_items_under(&bar, 64);
        let Some(title) = titles.iter().find(|t| norm_label(&el_name(t)) == segs[0]).cloned() else {
            return MenuPress::Err("That menu is gone".into());
        };
        let before: Vec<isize> = process_windows(pid).iter().map(|w| w.hwnd).collect();
        self.open_title(&title);
        let mut items: Vec<IUIAutomationElement> = Vec::new();
        for r in self.popup_roots(pid, &before) {
            items.extend(self.menu_items_under(&r, 160));
        }
        items.extend(self.menu_items_under(&title, 160));
        if items.is_empty() {
            if let Some(r) = el_rect(&title) {
                let _ = mouse_click_at(r.middle().0 as i32, r.middle().1 as i32, false, 1);
                std::thread::sleep(Duration::from_millis(160));
                for r in self.popup_roots(pid, &before) {
                    items.extend(self.menu_items_under(&r, 160));
                }
                items.extend(self.menu_items_under(&title, 160));
            }
        }
        if items.is_empty() {
            self.close_menu(hwnd, &title);
            return MenuPress::Err("That menu did not open".into());
        }
        for (si, seg) in segs.iter().enumerate().skip(1) {
            let Some(el) = items.iter().find(|c| norm_label(&el_name(c)) == *seg).cloned() else {
                self.close_menu(hwnd, &title);
                return MenuPress::Err("That menu is gone".into());
            };
            if si + 1 == segs.len() {
                unsafe {
                    if let Ok(inv) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                        if inv.Invoke().is_ok() {
                            self.menus.remove(&hwnd);
                            return MenuPress::Done;
                        }
                    }
                    if let Ok(leg) = el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId) {
                        if leg.DoDefaultAction().is_ok() {
                            self.menus.remove(&hwnd);
                            return MenuPress::Done;
                        }
                    }
                    if let Some(r) = el_rect(&el) {
                        if r.w > 0.0 && r.h > 0.0 {
                            return MenuPress::ClickAt(r);
                        }
                    }
                }
                self.close_menu(hwnd, &title);
                return MenuPress::Err("The menu did not open".into());
            }
            // open the submenu
            let before_sub: Vec<isize> = process_windows(pid).iter().map(|w| w.hwnd).collect();
            let mut expanded = false;
            unsafe {
                if let Ok(ec) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                    expanded = ec.Expand().is_ok();
                }
            }
            if !expanded {
                if let Some(r) = el_rect(&el) {
                    let _ = move_pointer_smooth(r.middle().0 as i32, r.middle().1 as i32, 80);
                }
            }
            std::thread::sleep(Duration::from_millis(140));
            items.clear();
            for r in self.popup_roots(pid, &before_sub) {
                items.extend(self.menu_items_under(&r, 160));
            }
            items.extend(self.menu_items_under(&el, 160));
            if items.is_empty() {
                self.close_menu(hwnd, &title);
                return MenuPress::Err("That menu is gone".into());
            }
        }
        self.close_menu(hwnd, &title);
        MenuPress::Err("That menu is gone".into())
    }

    fn menu_rect(&self, path: &str) -> Option<Rect> {
        let title = norm_label(path.split(" > ").next()?);
        for cache in self.menus.values() {
            if let Some((_, r)) = cache.titles.iter().find(|(n, _)| norm_label(n) == title) {
                return Some(*r);
            }
        }
        None
    }

    fn scrollable(&self, hwnd: isize) -> Option<IUIAutomationElement> {
        let root = (unsafe { self.uia.ElementFromHandle(h_from(hwnd)) }).ok()?;
        let until = Instant::now() + Duration::from_millis(400);
        let mut queue = VecDeque::from([(root, 0u32)]);
        let mut best: Option<(Rect, IUIAutomationElement)> = None;
        while let Some((e, depth)) = queue.pop_front() {
            if Instant::now() > until || depth > 16 {
                break;
            }
            if let Ok(sp) = unsafe { e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) } {
                let can = unsafe { sp.CurrentVerticallyScrollable().map(|b| b.as_bool()).unwrap_or(false) };
                if can {
                    if let Some(r) = el_rect(&e) {
                        if best.as_ref().is_none_or(|(b, _)| r.w * r.h > b.w * b.h) {
                            best = Some((r, e.clone()));
                        }
                    }
                }
            }
            if let Some(child) = opt(|| unsafe { self.walker.GetFirstChildElement(&e) }) {
                let mut c = Some(child);
                let mut n = 0;
                while let Some(k) = c {
                    if n > 40 {
                        break;
                    }
                    n += 1;
                    queue.push_back((k.clone(), depth + 1));
                    c = opt(|| unsafe { self.walker.GetNextSiblingElement(&k) });
                }
            }
        }
        best.map(|(_, e)| e)
    }
    fn scroll_edge(&self, hwnd: isize, bottom: bool) -> bool {
        let Some(e) = self.scrollable(hwnd) else { return false };
        if let Ok(sp) = unsafe { e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) } {
            let v = if bottom { 100.0 } else { 0.0 };
            if unsafe { sp.SetScrollPercent(-1.0, v) }.is_ok() {
                return true;
            }
        }
        false
    }
    fn scroll_percent(&self, hwnd: isize) -> Option<f64> {
        let e = self.scrollable(hwnd)?;
        let sp = unsafe { e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }.ok()?;
        unsafe { sp.CurrentVerticalScrollPercent().ok() }
    }

    fn focused_element(&self) -> Option<IUIAutomationElement> {
        unsafe { self.uia.GetFocusedElement().ok() }
    }
    fn focused_field(&self) -> bool {
        let Some(f) = self.focused_element() else { return false };
        let ct = el_ct(&f);
        if matches!(ct, 50004 | 50003) {
            return true;
        }
        if ct == 50030 {
            return el_has_value(&f)
                && unsafe {
                    f.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .ok()
                        .and_then(|v| v.CurrentIsReadOnly().ok())
                        .map(|b| !b.as_bool())
                        .unwrap_or(false)
                };
        }
        false
    }
    fn focused_rect(&self) -> Option<Rect> {
        el_rect(&self.focused_element()?)
    }
    fn password_rects(&self) -> Vec<Rect> {
        let mut out = Vec::new();
        let until = Instant::now() + Duration::from_millis(300);
        let cond = match unsafe { self.uia.CreatePropertyCondition(UIA_IsPasswordPropertyId, &VARIANT::from(true)) } {
            Ok(c) => c,
            Err(_) => return out,
        };
        let root = match unsafe { self.uia.GetRootElement() } {
            Ok(r) => r,
            Err(_) => return out,
        };
        let wins: Vec<WinInfo> = visible_windows();
        for w in wins.iter().take(30) {
            if Instant::now() > until {
                break;
            }
            if let Ok(el) = unsafe { self.uia.ElementFromHandle(h_from(w.hwnd)) } {
                unsafe {
                    if let Ok(list) = el.FindAll(TreeScope_Subtree, &cond) {
                        let n = list.Length().unwrap_or(0);
                        for i in 0..n.min(8) {
                            if let Ok(p) = list.GetElement(i) {
                                if let Some(r) = el_rect(&p) {
                                    if !el_offscreen(&p) {
                                        out.push(r);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let _ = root;
        out
    }
    fn probe_menu(&self, hwnd: isize) -> String {
        let mut out = String::new();
        let Ok(root) = (unsafe { self.uia.ElementFromHandle(h_from(hwnd)) }) else { return "no root".into() };
        let Some(bar) = self.menu_bar(&root) else { return "no menu bar element".into() };
        let kids = self.menu_children(&bar, 10);
        out.push_str(&format!("bar name={:?} ct={} kids={}\n", el_name(&bar), el_ct(&bar), kids.len()));
        let pid = pid_of(h_from(hwnd));
        let before: Vec<isize> = visible_windows().iter().filter(|w| w.pid == pid).map(|w| w.hwnd).collect();
        for k in kids.iter().take(1) {
            out.push_str(&format!("title name={:?} ct={} off={} en={} rect={:?}\n", el_name(k), el_ct(k), el_offscreen(k), el_enabled(k), el_rect(k)));
            unsafe {
                if let Ok(inv) = k.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                    out.push_str(&format!("invoke: {:?}\n", inv.Invoke().err().map(|e| e.code())));
                } else {
                    out.push_str("invoke: none\n");
                }
                std::thread::sleep(Duration::from_millis(200));
                out.push_str(&format!("children after invoke={} windows after invoke={:?}\n", self.menu_children(k, 20).len(), process_windows(pid).iter().map(|w| (w.hwnd, w.class.clone(), w.title.clone(), w.rect)).collect::<Vec<_>>()));
                for w in process_windows(pid).iter().filter(|w| !before.contains(&w.hwnd)) {
                    out.push_str(&format!("popup {:x} class={:?} title={:?} rect={:?}\n", w.hwnd, w.class, w.title, w.rect));
                    if let Ok(e) = self.uia.ElementFromHandle(h_from(w.hwnd)) {
                        let mut q = VecDeque::from([(e, 0u32)]);
                        let mut n = 0;
                        while let Some((el, d)) = q.pop_front() {
                            if n > 40 { break; }
                            n += 1;
                            out.push_str(&format!("  {}{} {:?} off={} en={}\n", "  ".repeat(d as usize), el_ct(&el), el_name(&el), el_offscreen(&el), el_enabled(&el)));
                            if d < 4 {
                                if let Some(c) = opt(|| self.walker.GetFirstChildElement(&el)) {
                                    let mut cur = Some(c);
                                    let mut m = 0;
                                    while let Some(ch) = cur {
                                        if m > 20 { break; }
                                        m += 1;
                                        q.push_back((ch.clone(), d + 1));
                                        cur = opt(|| self.walker.GetNextSiblingElement(&ch));
                                    }
                                }
                            }
                        }
                    }
                }
                if let Ok(ec) = k.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                    let st = ec.CurrentExpandCollapseState().map(|s| s.0).unwrap_or(-1);
                    let r = ec.Expand().err().map(|e| e.code());
                    std::thread::sleep(Duration::from_millis(250));
                    out.push_str(&format!("expand: state={st} result={r:?} children={} windows={:?}\n", self.menu_children(k, 20).len(), visible_windows().iter().filter(|w| w.pid == pid).map(|w| (w.hwnd, w.title.clone(), w.rect)).collect::<Vec<_>>()));
                    for w in visible_windows().iter().filter(|w| w.pid == pid && !before.contains(&w.hwnd)) {
                        out.push_str(&format!("new window {:x} {:?} rect={:?}\n", w.hwnd, w.title, w.rect));
                        if let Ok(e) = self.uia.ElementFromHandle(h_from(w.hwnd)) {
                            let mut q = VecDeque::from([(e, 0u32)]);
                            let mut n = 0;
                            while let Some((el, d)) = q.pop_front() {
                                if n > 30 { break; }
                                n += 1;
                                out.push_str(&format!("  {}{} {:?} off={}\n", "  ".repeat(d as usize), el_ct(&el), el_name(&el), el_offscreen(&el)));
                                if d < 3 {
                                    if let Some(c) = opt(|| self.walker.GetFirstChildElement(&el)) {
                                        let mut cur = Some(c);
                                        let mut m = 0;
                                        while let Some(ch) = cur {
                                            if m > 15 { break; }
                                            m += 1;
                                            q.push_back((ch.clone(), d + 1));
                                            cur = opt(|| self.walker.GetNextSiblingElement(&ch));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let _ = ec.Collapse();
                } else {
                    out.push_str("expand: none\n");
                }
                if let Ok(leg) = k.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId) {
                    out.push_str(&format!("legacy: name={:?} desc={:?} role={:?}\n", leg.CurrentName().map(|b| b.to_string()).ok(), leg.CurrentDescription().map(|b| b.to_string()).ok(), leg.CurrentRole().ok()));
                } else {
                    out.push_str("legacy: none\n");
                }
            }
        }
        out
    }
    fn dump_tree(&self, hwnd: isize) -> String {
        let mut out = String::new();
        let Ok(root) = (unsafe { self.uia.ElementFromHandle(h_from(hwnd)) }) else { return "no root".into() };
        let mut queue = VecDeque::from([(root.clone(), 0u32)]);
        let mut n = 0;
        while let Some((e, d)) = queue.pop_front() {
            if n > 140 {
                break;
            }
            n += 1;
            out.push_str(&format!("{}{} {:?} off={} en={}\n", "  ".repeat(d as usize), el_ct(&e), el_name(&e), el_offscreen(&e), el_enabled(&e)));
            if d < 5 {
                if let Some(c) = opt(|| unsafe { self.walker.GetFirstChildElement(&e) }) {
                    let mut cur = Some(c);
                    let mut k = 0;
                    while let Some(ch) = cur {
                        if k > 30 {
                            break;
                        }
                        k += 1;
                        queue.push_back((ch.clone(), d + 1));
                        cur = opt(|| unsafe { self.walker.GetNextSiblingElement(&ch) });
                    }
                }
            }
        }
        out
    }
    fn signature(&self, hwnd: isize) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |s: &str| {
            for b in s.bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        };
        mix(&window_title(h_from(hwnd)));
        if let Some(r) = rect_of_window(h_from(hwnd)) {
            mix(&format!("{},{},{}x{}", r.x, r.y, r.w, r.h));
        }
        if let Ok(root) = unsafe { self.uia.ElementFromHandle(h_from(hwnd)) } {
            let mut queue = VecDeque::from([(root, 0u32)]);
            let mut n = 0;
            let until = Instant::now() + Duration::from_millis(120);
            while let Some((e, depth)) = queue.pop_front() {
                if n > 60 || depth > 5 || Instant::now() > until {
                    break;
                }
                n += 1;
                mix(&el_name(&e));
                mix(&el_ct(&e).to_string());
                if let Some(c) = opt(|| unsafe { self.walker.GetFirstChildElement(&e) }) {
                    queue.push_back((c, depth + 1));
                }
                if let Some(s) = opt(|| unsafe { self.walker.GetNextSiblingElement(&e) }) {
                    // siblings are walked by caller when the element came from a sibling chain; approximate with child only
                    let _ = s;
                }
            }
        }
        if let Some(f) = self.focused_element() {
            mix(&el_name(&f));
            mix(&el_ct(&f).to_string());
        }
        h
    }
}

struct UiaClient {
    tx: Mutex<Sender<(Req, Sender<Resp>)>>,
}
impl UiaClient {
    fn new() -> Self {
        let (tx, rx) = channel::<(Req, Sender<Resp>)>();
        std::thread::Builder::new()
            .name("swooplet-uia".into())
            .spawn(move || {
                let mut worker = match UiaWorker::new() {
                    Ok(w) => w,
                    Err(e) => {
                        eprintln!("[uia] {e}");
                        while let Ok((_, reply)) = rx.recv() {
                            let _ = reply.send(Resp::Err(e.clone()));
                        }
                        return;
                    }
                };
                while let Ok((req, reply)) = rx.recv() {
                    let resp = match req {
                        Req::Screen { hwnd, read_menus } => Resp::Screen(worker.screen(hwnd, read_menus)),
                        Req::Menus { hwnd } => {
                            worker.advance_menus(hwnd, Instant::now() + Duration::from_millis(1500));
                            Resp::Menus(worker.menus.get(&hwnd).map(|m| m.found.clone()).unwrap_or_default())
                        }
                        Req::Rect { id } => Resp::Rect(worker.rect(id)),
                        Req::MenuRect { path } => Resp::MenuRect(worker.menu_rect(&path)),
                        Req::ClickRow { id, how } => match worker.click_row(id, how) {
                            Ok(b) => Resp::Click(b),
                            Err(e) => Resp::Err(e),
                        },
                        Req::SetRow { id, value } => Resp::Set(worker.set_row(id, &value)),
                        Req::PressMenu { hwnd, path } => Resp::MenuPress(worker.press_menu(hwnd, &path)),
                        Req::ScrollEdge { hwnd, bottom } => Resp::Bool(worker.scroll_edge(hwnd, bottom)),
                        Req::FocusedField => Resp::Bool(worker.focused_field()),
                        Req::FocusedRect => Resp::FocusedRect(worker.focused_rect()),
                        Req::FocusRow { id } => match worker.focus_row(id) {
                            Ok(b) => Resp::Click(b),
                            Err(e) => Resp::Err(e),
                        },
                        Req::IsRowFocused { id } => Resp::Bool(worker.is_row_focused(id)),
                        Req::Signature { hwnd } => Resp::Sig(worker.signature(hwnd)),
                        Req::PasswordRects => Resp::Rects(worker.password_rects()),
                        Req::ScrollPercent { hwnd } => Resp::Percent(worker.scroll_percent(hwnd)),
                        Req::DumpTree { hwnd } => Resp::Text(worker.dump_tree(hwnd)),
                        Req::ProbeMenu { hwnd } => Resp::Text(worker.probe_menu(hwnd)),
                    };
                    let _ = reply.send(resp);
                }
            })
            .expect("uia thread");
        UiaClient { tx: Mutex::new(tx) }
    }
    fn ask(&self, req: Req, timeout: Duration) -> Result<Resp, String> {
        let (tx, rx) = channel();
        self.tx.lock().unwrap().send((req, tx)).map_err(|_| "The Windows accessibility service stopped".to_string())?;
        rx.recv_timeout(timeout).map_err(|_| "Windows did not answer in time (the window may be busy or runs as administrator)".to_string())
    }
}

// ---------- input (SendInput) ----------

fn input_key(vk: u16, down: bool, unicode: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    let scan;
    let vk_field;
    if unicode {
        flags = KEYEVENTF_UNICODE;
        scan = vk;
        vk_field = 0;
    } else {
        let mapped = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let extended = matches!(vk, 0x2E | 0x28 | 0x23 | 0x24 | 0x2D | 0x25 | 0x22 | 0x21 | 0x27 | 0x26 | 0x5B | 0x5C | 0x5D | 0x90 | 0x2C | 0xA3 | 0xA5);
        if mapped != 0 {
            flags |= KEYEVENTF_SCANCODE;
            scan = mapped;
            vk_field = 0;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
        } else {
            scan = 0;
            vk_field = vk;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
        }
    }
    if down {
        // no KEYUP
    } else {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: windows::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk_field), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}
fn input_mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: windows::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    }
}
fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) } as usize;
    if sent != inputs.len() {
        return Err("Windows did not accept the input (the window in front may run as administrator, or another window has the input)".into());
    }
    Ok(())
}
fn abs_coord(v: i32, left: i32, extent: i32) -> i32 {
    if extent <= 1 {
        return 0;
    }
    let span = extent - 1;
    ((v - left) as i64 * 65535 + (span as i64 / 2)) as i32 / span
}
fn move_pointer(x: i32, y: i32) -> Result<(), String> {
    let (left, top, w, h) = unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    };
    if w <= 0 || h <= 0 {
        return Err("The screen is not reachable".into());
    }
    let ax = abs_coord(x, left, w);
    let ay = abs_coord(y, top, h);
    send_inputs(&[input_mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, ax, ay, 0)])
}
fn move_pointer_smooth(to_x: i32, to_y: i32, duration_ms: u64) -> Result<(), String> {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let steps = ((duration_ms / 16).max(1)) as i32;
    let start = Instant::now();
    for i in 1..=steps {
        let k = i as f64 / steps as f64;
        let x = (pt.x as f64 + (to_x - pt.x) as f64 * k).round() as i32;
        let y = (pt.y as f64 + (to_y - pt.y) as f64 * k).round() as i32;
        move_pointer(x, y)?;
        let due = start + Duration::from_millis(duration_ms * i as u64 / steps as u64);
        let now = Instant::now();
        if due > now {
            std::thread::sleep((due - now).min(Duration::from_millis(30)));
        }
    }
    Ok(())
}
fn button_flag(right: bool, down: bool) -> MOUSE_EVENT_FLAGS {
    match (right, down) {
        (false, true) => MOUSEEVENTF_LEFTDOWN,
        (false, false) => MOUSEEVENTF_LEFTUP,
        (true, true) => MOUSEEVENTF_RIGHTDOWN,
        (true, false) => MOUSEEVENTF_RIGHTUP,
    }
}
fn mouse_click_at(x: i32, y: i32, right: bool, count: u32) -> Result<(), String> {
    move_pointer(x, y)?;
    std::thread::sleep(Duration::from_millis(20));
    for _ in 0..count {
        send_inputs(&[input_mouse(button_flag(right, true), 0, 0, 0)])?;
        std::thread::sleep(Duration::from_millis(15));
        send_inputs(&[input_mouse(button_flag(right, false), 0, 0, 0)])?;
        std::thread::sleep(Duration::from_millis(35));
    }
    Ok(())
}
fn drag_from_to(ax: i32, ay: i32, bx: i32, by: i32) -> Result<(), String> {
    move_pointer_smooth(ax, ay, 140)?;
    std::thread::sleep(Duration::from_millis(80));
    send_inputs(&[input_mouse(MOUSEEVENTF_LEFTDOWN, 0, 0, 0)])?;
    let result = (|| -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(120));
        let steps = 26;
        let start = Instant::now();
        for i in 1..=steps {
            let k = i as f64 / steps as f64;
            let x = (ax as f64 + (bx - ax) as f64 * k).round() as i32;
            let y = (ay as f64 + (by - ay) as f64 * k).round() as i32;
            move_pointer(x, y)?;
            let due = start + Duration::from_millis(420 * i as u64 / steps as u64);
            if let Some(d) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(d.min(Duration::from_millis(30)));
            }
        }
        std::thread::sleep(Duration::from_millis(140));
        Ok(())
    })();
    // Always let go of the button, even if the move failed.
    let up = send_inputs(&[input_mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0)]);
    result.and(up)
}
fn wheel_at(x: i32, y: i32, way: &str, by: u32) -> Result<(), String> {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    move_pointer(x, y)?;
    std::thread::sleep(Duration::from_millis(25));
    let notches = by.clamp(1, 60) as i32;
    let result = (|| -> Result<(), String> {
        for _ in 0..notches {
            let (flag, data) = match way {
                "up" => (MOUSEEVENTF_WHEEL, 120u32),
                "down" => (MOUSEEVENTF_WHEEL, (-120i32) as u32),
                "left" => (MOUSEEVENTF_HWHEEL, (-120i32) as u32),
                _ => (MOUSEEVENTF_HWHEEL, 120u32),
            };
            send_inputs(&[input_mouse(flag, 0, 0, data)])?;
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    })();
    let _ = move_pointer(pt.x, pt.y);
    result
}
fn vk_name(key: &str) -> Option<u16> {
    let k = key.trim().to_ascii_lowercase();
    Some(match k.as_str() {
        "enter" | "return" => 0x0D,
        "space" => 0x20,
        "tab" => 0x09,
        "backspace" | "back" => 0x08,
        "delete" | "del" | "forwarddelete" => 0x2E,
        "escape" | "esc" => 0x1B,
        "shift" => 0x10,
        "ctrl" | "control" => 0x11,
        "alt" | "option" => 0x12,
        "win" | "windows" | "super" | "cmd" | "command" => 0x5B,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "insert" | "ins" => 0x2D,
        "capslock" => 0x14,
        "numlock" => 0x90,
        "printscreen" | "print" => 0x2C,
        "pause" => 0x13,
        "equals" | "equal" => 0xBB,
        "plus" | "add" => 0x6B,
        "minus" | "subtract" => 0x6D,
        "times" | "multiply" => 0x6A,
        "divide" => 0x6F,
        "decimal" | "period" | "dot" => 0xBE,
        "f1" => 0x70, "f2" => 0x71, "f3" => 0x72, "f4" => 0x73, "f5" => 0x74, "f6" => 0x75,
        "f7" => 0x76, "f8" => 0x77, "f9" => 0x78, "f10" => 0x79, "f11" => 0x7A, "f12" => 0x7B,
        _ => {
            let chars: Vec<char> = key.chars().collect();
            if chars.len() == 1 && chars[0].is_ascii() {
                let scan = unsafe { VkKeyScanW(chars[0] as u16) };
                if scan != -1 {
                    return Some((scan & 0xFF) as u16);
                }
            }
            return None;
        }
    })
}
/// Turns a chord ("ctrl+shift+t") into modifier keys and the main key.
fn chord(keys: &str) -> Result<(Vec<u16>, u16), String> {
    let parts: Vec<&str> = keys.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let mut mods: Vec<u16> = Vec::new();
    let mut main: Option<u16> = None;
    for (i, p) in parts.iter().enumerate() {
        let l = p.to_ascii_lowercase();
        let is_mod = matches!(l.as_str(), "ctrl" | "control" | "shift" | "alt" | "option" | "win" | "windows" | "super" | "cmd" | "command");
        if is_mod && i + 1 < parts.len() {
            let vk = match l.as_str() {
                "ctrl" | "control" => 0x11,
                "shift" => 0x10,
                "alt" | "option" => 0x12,
                _ => 0x5B,
            };
            if !mods.contains(&vk) {
                mods.push(vk);
            }
            continue;
        }
        if main.is_some() {
            return Err(format!("I don't know the key {keys}"));
        }
        let vk = vk_name(p).ok_or_else(|| format!("I don't know the key {keys}"))?;
        // A shifted symbol ("?" or ":") carries its own shift/ctrl/alt state.
        let chars: Vec<char> = p.chars().collect();
        if chars.len() == 1 && chars[0].is_ascii() {
            let scan = unsafe { VkKeyScanW(chars[0] as u16) };
            if scan != -1 {
                let hi = ((scan >> 8) & 0xFF) as u8;
                if hi & 1 != 0 && !mods.contains(&0x10) { mods.push(0x10); }
                if hi & 2 != 0 && !mods.contains(&0x11) { mods.push(0x11); }
                if hi & 4 != 0 && !mods.contains(&0x12) { mods.push(0x12); }
            }
        }
        main = Some(vk);
    }
    let main = main.ok_or_else(|| format!("I don't know the key {keys}"))?;
    Ok((mods, main))
}
fn press_keys(keys: &str) -> Result<(), String> {
    let (mods, main) = chord(keys)?;
    let mut down: Vec<INPUT> = mods.iter().map(|&m| input_key(m, true, false)).collect();
    down.push(input_key(main, true, false));
    send_inputs(&down)?;
    std::thread::sleep(Duration::from_millis(12));
    let mut up: Vec<INPUT> = vec![input_key(main, false, false)];
    up.extend(mods.iter().rev().map(|&m| input_key(m, false, false)));
    send_inputs(&up)?;
    std::thread::sleep(Duration::from_millis(8));
    Ok(())
}
fn type_text(text: &str, soft: bool) -> Result<(), String> {
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            press_keys(if soft { "shift+enter" } else { "enter" })?;
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let units: Vec<u16> = line.encode_utf16().collect();
        for chunk in units.chunks(32) {
            let mut inputs = Vec::with_capacity(chunk.len() * 2);
            for &u in chunk {
                inputs.push(input_key(u, true, true));
                inputs.push(input_key(u, false, true));
            }
            send_inputs(&inputs)?;
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    Ok(())
}
fn is_select_all(k: &str) -> bool {
    matches!(k.trim().to_lowercase().replace(' ', "").as_str(), "cmd+a" | "ctrl+a" | "control+a" | "command+a" | "selectall")
}
pub fn knows_key(keys: &str) -> bool {
    keys.split('+').all(|k| {
        matches!(k.trim().to_lowercase().as_str(), "ctrl" | "control" | "alt" | "option" | "shift" | "win" | "windows" | "super" | "cmd" | "command") || vk_name(k).is_some()
    })
}
fn release_held_input() {
    let mut inputs = Vec::new();
    for &vk in &[0x10u16, 0x11, 0x12, 0x5B, 0x5C] {
        if unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0 {
            inputs.push(input_key(vk, false, false));
        }
    }
    inputs.push(input_mouse(MOUSEEVENTF_LEFTUP, 0, 0, 0));
    inputs.push(input_mouse(MOUSEEVENTF_RIGHTUP, 0, 0, 0));
    inputs.push(input_mouse(MOUSEEVENTF_MIDDLEUP, 0, 0, 0));
    let _ = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

// ---------- installed apps (Start menu shortcuts, App Paths, running windows) ----------

#[derive(Clone, Default)]
struct LaunchInfo {
    target: String,
    args: String,
    cwd: String,
}
#[derive(Default)]
struct Registry {
    entries: Vec<AppEntry>,
    launches: HashMap<String, LaunchInfo>,
    scanned_at: Option<Instant>,
}

fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}
fn read_lnk(path: &Path) -> Option<(String, String, String)> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        let wpath = wide(&path.to_string_lossy());
        file.Load(PCWSTR(wpath.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        let mut target = String::new();
        if link.GetPath(&mut buf, std::ptr::null_mut(), 0).is_ok() {
            target = from_wide(&buf);
        }
        let mut args = String::new();
        let mut abuf = [0u16; 1024];
        if link.GetArguments(&mut abuf).is_ok() {
            args = from_wide(&abuf);
        }
        let mut cwd = String::new();
        let mut cbuf = [0u16; 1024];
        if link.GetWorkingDirectory(&mut cbuf).is_ok() {
            cwd = from_wide(&cbuf);
        }
        Some((target, args, cwd))
    }
}
fn read_url(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|l| l.trim().strip_prefix("URL=").map(|u| u.trim().to_string())).filter(|u| !u.is_empty())
}
fn walk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 || out.len() > 600 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_files(&p, depth + 1, out);
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            if ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url") {
                out.push(p);
            }
        }
    }
}
fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, windows::Win32::UI::Shell::KNOWN_FOLDER_FLAG(0), None).ok()?;
        let mut len = 0usize;
        while *p.0.add(len) != 0 && len < 4096 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len));
        CoTaskMemFree(Some(p.0 as *const c_void));
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}
fn reg_string(root: HKEY, subkey: &str, value: &str) -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        let wsub = wide(subkey);
        if RegOpenKeyExW(root, PCWSTR(wsub.as_ptr()), None, KEY_READ, &mut key) != windows::Win32::Foundation::ERROR_SUCCESS {
            return None;
        }
        let wval = wide(value);
        let name = if value.is_empty() { PCWSTR(std::ptr::null()) } else { PCWSTR(wval.as_ptr()) };
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        let mut result = None;
        if RegQueryValueExW(key, name, None, Some(&mut ty), None, Some(&mut len)) == windows::Win32::Foundation::ERROR_SUCCESS && len > 0 {
            let mut buf = vec![0u8; len as usize + 2];
            let mut len2 = buf.len() as u32;
            if RegQueryValueExW(key, name, None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut len2)) == windows::Win32::Foundation::ERROR_SUCCESS {
                if ty == REG_SZ || ty == windows::Win32::System::Registry::REG_EXPAND_SZ {
                    let units: Vec<u16> = buf[..len2 as usize].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
                    let s = from_wide(&units);
                    if !s.is_empty() {
                        result = Some(s);
                    }
                }
            }
        }
        let _ = RegCloseKey(key);
        result
    }
}
fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    unsafe {
        let src = wide(s);
        let mut buf = vec![0u16; 1024];
        let n = ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), Some(&mut buf));
        if n > 0 && (n as usize) <= buf.len() {
            from_wide(&buf[..n as usize])
        } else {
            s.to_string()
        }
    }
}
fn reg_subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        let wsub = wide(subkey);
        if RegOpenKeyExW(root, PCWSTR(wsub.as_ptr()), None, KEY_READ, &mut key) != windows::Win32::Foundation::ERROR_SUCCESS {
            return out;
        }
        let mut i = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let r = RegEnumKeyExW(key, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None);
            if r != windows::Win32::Foundation::ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
            i += 1;
            if out.len() > 600 {
                break;
            }
        }
        let _ = RegCloseKey(key);
    }
    out
}
fn current_exe_path() -> String {
    unsafe {
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(None, &mut buf);
        if n == 0 { String::new() } else { from_wide(&buf[..n as usize]) }
    }
}
fn discover_registry() -> Registry {
    com_init();
    let own_exe = current_exe_path();
    let mut entries: Vec<AppEntry> = Vec::new();
    let mut launches: HashMap<String, LaunchInfo> = HashMap::new();
    let mut seen_targets: HashSet<String> = HashSet::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(p) = known_folder(&FOLDERID_Programs) { dirs.push(p); }
    if let Some(p) = known_folder(&FOLDERID_CommonPrograms) { dirs.push(p); }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let p = PathBuf::from(appdata).join("Microsoft").join("Windows").join("Start Menu").join("Programs");
        if p.is_dir() { dirs.push(p); }
        let pinned = PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("Microsoft").join("Internet Explorer").join("Quick Launch").join("User Pinned").join("TaskBar");
        if pinned.is_dir() { dirs.push(pinned); }
    }
    if let Some(pd) = std::env::var_os("ProgramData") {
        let p = PathBuf::from(pd).join("Microsoft").join("Windows").join("Start Menu").join("Programs");
        if p.is_dir() { dirs.push(p); }
    }
    let mut files = Vec::new();
    for d in &dirs {
        walk_files(d, 0, &mut files);
    }
    let mut seen_files = HashSet::new();
    for f in files {
        let key = f.to_string_lossy().to_ascii_lowercase();
        if !seen_files.insert(key) {
            continue;
        }
        let name = f.file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let ext = f.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let (target, args, cwd) = if ext == "lnk" {
            read_lnk(&f).unwrap_or_default()
        } else if ext == "url" {
            (read_url(&f).unwrap_or_default(), String::new(), String::new())
        } else {
            continue;
        };
        let target = expand_env(&target);
        if !target.is_empty() && same_path(&target, &own_exe) {
            continue;
        }
        if !target.is_empty() && target.to_ascii_lowercase().ends_with("\\swooplet.exe") {
            continue;
        }
        let nkey = norm_app(&name);
        if nkey.is_empty() || seen_names.contains(&nkey) {
            continue;
        }
        if !target.is_empty() && seen_targets.contains(&target.to_ascii_lowercase()) {
            continue;
        }
        seen_names.insert(nkey);
        if !target.is_empty() {
            seen_targets.insert(target.to_ascii_lowercase());
        }
        let id = format!("startmenu:{}", f.to_string_lossy().to_ascii_lowercase());
        launches.insert(id.clone(), LaunchInfo { target: target.clone(), args, cwd });
        entries.push(AppEntry {
            id,
            names: vec![name],
            description: String::new(),
            keywords: Vec::new(),
            categories: Vec::new(),
            handles: Vec::new(),
            launch: f.to_string_lossy().into_owned(),
            source: "startmenu".into(),
            running: false,
            windows: 0,
        });
    }
    // App Paths in the registry
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for sub in ["SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths", "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\App Paths"] {
            for key in reg_subkeys(root, sub) {
                let path = reg_string(root, &format!("{sub}\\{key}"), "");
                let Some(path) = path else { continue };
                let path = expand_env(&path).trim().trim_matches('"').to_string();
                if path.is_empty() || !Path::new(&path).is_file() {
                    continue;
                }
                if same_path(&path, &own_exe) || path.to_ascii_lowercase().ends_with("\\swooplet.exe") {
                    continue;
                }
                if seen_targets.contains(&path.to_ascii_lowercase()) {
                    continue;
                }
                let name = key.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
                let nkey = norm_app(&name);
                if nkey.is_empty() || seen_names.contains(&nkey) {
                    continue;
                }
                seen_names.insert(nkey);
                seen_targets.insert(path.to_ascii_lowercase());
                let id = format!("apppath:{}", path.to_ascii_lowercase());
                launches.insert(id.clone(), LaunchInfo { target: path.clone(), args: String::new(), cwd: String::new() });
                entries.push(AppEntry {
                    id,
                    names: vec![name],
                    description: String::new(),
                    keywords: Vec::new(),
                    categories: Vec::new(),
                    handles: Vec::new(),
                    launch: path,
                    source: "registry".into(),
                    running: false,
                    windows: 0,
                });
            }
        }
    }
    Registry { entries, launches, scanned_at: Some(Instant::now()) }
}
fn running_processes() -> Vec<(u32, String, String, usize, Option<Rect>)> {
    let mut map: HashMap<u32, (String, String, usize, Option<Rect>)> = HashMap::new();
    for w in visible_windows() {
        let exe = w.exe.clone();
        let name = if exe.is_empty() { w.title.clone() } else { exe_stem(&exe) };
        let entry = map.entry(w.pid).or_insert((exe, name, 0, w.rect));
        entry.2 += 1;
        if entry.3.is_none() {
            entry.3 = w.rect;
        }
    }
    map.into_iter().map(|(pid, (exe, name, windows, rect))| (pid, exe, name, windows, rect)).collect()
}
/// Does an installed app entry belong to this running executable?
fn entry_matches_exe(e: &AppEntry, target: &str, exe: &str) -> bool {
    if exe.is_empty() {
        return false;
    }
    if !target.is_empty() && same_path(target, exe) {
        return true;
    }
    let exe_stem = norm_app(&stem(exe));
    if !exe_stem.is_empty() {
        if !target.is_empty() && norm_app(&stem(target)) == exe_stem {
            return true;
        }
        // shell shortcuts (File Explorer) have no target path: match the display name
        let disp = norm_app(e.display_name());
        if exe_stem.len() >= 3 && (disp == exe_stem || disp.contains(&exe_stem)) {
            return true;
        }
    }
    false
}

fn entry_target<'a>(id: &str, entry: &'a AppEntry, launches: &'a HashMap<String, LaunchInfo>) -> &'a str {
    if let Some(l) = launches.get(id) {
        if !l.target.is_empty() {
            return &l.target;
        }
    }
    &entry.launch
}
fn snapshot(reg: &Registry) -> Vec<AppEntry> {
    let mut entries = reg.entries.clone();
    for (_pid, exe, name, windows, _rect) in running_processes() {
        let exe_l = exe.to_ascii_lowercase();
        let nkey = norm_app(&name);
        let found = entries.iter().position(|e| {
            let t = entry_target(&e.id, e, &reg.launches);
            entry_matches_exe(e, t, &exe) || norm_app(e.display_name()) == nkey
        });
        if let Some(i) = found {
            entries[i].running = true;
            entries[i].windows += windows;
        } else if !exe.is_empty() {
            entries.push(AppEntry {
                id: format!("running:{}", exe_l),
                names: vec![name],
                description: String::new(),
                keywords: Vec::new(),
                categories: Vec::new(),
                handles: Vec::new(),
                launch: exe,
                source: "running".into(),
                running: true,
                windows,
            });
        }
    }
    entries.sort_by(|a, b| {
        (!a.running, a.display_name().to_lowercase(), a.id.to_lowercase()).cmp(&(!b.running, b.display_name().to_lowercase(), b.id.to_lowercase()))
    });
    entries
}
fn resolve_in(entries: &[AppEntry], reg: &Registry, query: &str) -> Option<AppEntry> {
    let q = norm_app(query);
    if q.is_empty() {
        return None;
    }
    let score = |e: &AppEntry| -> Option<u8> {
        if e.id.eq_ignore_ascii_case(query.trim()) || e.stable_id().eq_ignore_ascii_case(query.trim()) || e.launch.eq_ignore_ascii_case(query.trim()) {
            return Some(0);
        }
        let names: Vec<String> = e.names.iter().map(|n| norm_app(n)).chain(std::iter::once(norm_app(&stem(entry_target(&e.id, e, &reg.launches))))).collect();
        let mut best: Option<u8> = None;
        for n in names {
            if n.is_empty() {
                continue;
            }
            let s = if n == q { Some(0) } else if n.starts_with(&q) || q.starts_with(&n) { Some(1) } else if n.contains(&q) || q.contains(&n) { Some(2) } else {
                let qw: Vec<&str> = q.split_whitespace().collect();
                let nw: Vec<&str> = n.split_whitespace().collect();
                if qw.iter().all(|w| nw.contains(w)) || nw.iter().all(|w| qw.contains(w)) { Some(3) } else { None }
            };
            if let Some(s) = s {
                best = Some(best.map_or(s, |b| b.min(s)));
            }
        }
        best
    };
    entries.iter().filter_map(|e| score(e).map(|s| (s, e))).min_by_key(|(s, e)| (*s, !e.running, e.display_name().to_lowercase())).map(|(_, e)| e.clone())
}

// ---------- Win32 menus (fast and exact for classic menu bars) ----------

fn menu_label(hmenu: HMENU, pos: i32) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetMenuStringW(hmenu, pos as u32, Some(&mut buf), MF_BYPOSITION) };
    if n <= 0 {
        return String::new();
    }
    let s = String::from_utf16_lossy(&buf[..n as usize]);
    let s = s.split('\t').next().unwrap_or(&s);
    s.replace('&', "").trim().to_string()
}
fn hmenu_walk(hmenu: HMENU, prefix: &str, out: &mut Vec<String>, depth: usize) {
    if depth > 5 || out.len() > 500 {
        return;
    }
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    for i in 0..count.max(0) {
        let name = menu_label(hmenu, i);
        if name.is_empty() {
            continue;
        }
        let path = if prefix.is_empty() { name.clone() } else { format!("{prefix} > {name}") };
        let sub = unsafe { GetSubMenu(hmenu, i) };
        if !sub.0.is_null() {
            hmenu_walk(sub, &path, out, depth + 1);
        } else {
            let id = unsafe { GetMenuItemID(hmenu, i) };
            let state = unsafe { GetMenuState(hmenu, i as u32, MF_BYPOSITION) };
            if id != u32::MAX && (state & (MF_GRAYED.0 | MF_DISABLED.0)) == 0 {
                out.push(menu_name(&path));
            }
        }
    }
}
fn hmenu_menus(hwnd: HWND) -> Vec<String> {
    let menu = unsafe { GetMenu(hwnd) };
    if menu.0.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    hmenu_walk(menu, "", &mut out, 0);
    out
}
/// Presses a Win32 menu command by its command id. None: this window has no Win32 menu or the path is not in it.
fn hmenu_press(hwnd: HWND, path: &str) -> Option<Result<(), String>> {
    let menu = unsafe { GetMenu(hwnd) };
    if menu.0.is_null() {
        return None;
    }
    let segs: Vec<String> = path.split(" > ").map(norm_label).collect();
    let mut cur = menu;
    for (si, seg) in segs.iter().enumerate() {
        let count = unsafe { GetMenuItemCount(Some(cur)) };
        let mut found = None;
        for i in 0..count.max(0) {
            if norm_label(&menu_label(cur, i)) == *seg {
                found = Some(i);
                break;
            }
        }
        let Some(i) = found else { return None };
        if si + 1 == segs.len() {
            let id = unsafe { GetMenuItemID(cur, i) };
            if id == u32::MAX {
                return None;
            }
            let state = unsafe { GetMenuState(cur, i as u32, MF_BYPOSITION) };
            if state & (MF_GRAYED.0 | MF_DISABLED.0) != 0 {
                return Some(Err("That menu entry is disabled".into()));
            }
            return Some(unsafe { PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(id as usize), LPARAM(0)) }.map_err(|_| "The menu did not open".to_string()));
        }
        let sub = unsafe { GetSubMenu(cur, i) };
        if sub.0.is_null() {
            return None;
        }
        cur = sub;
    }
    None
}

// ---------- the host core (also usable from tests without a Tauri window) ----------

pub struct Core {
    uia: UiaClient,
    registry: Arc<Mutex<Registry>>,
    scanning: AtomicBool,
    beside: AtomicBool,
    busy: AtomicBool,
    elevated: AtomicBool,
    saved: Mutex<HashMap<isize, (isize, RECT)>>,
}

impl Core {
    pub fn new() -> Self {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let core = Core {
            uia: UiaClient::new(),
            registry: Arc::new(Mutex::new(Registry::default())),
            scanning: AtomicBool::new(false),
            beside: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            elevated: AtomicBool::new(false),
            saved: Mutex::new(HashMap::new()),
        };
        core.kick_refresh();
        core
    }
    fn kick_refresh(&self) {
        if self.scanning.swap(true, Ordering::AcqRel) {
            return;
        }
        let registry = Arc::clone(&self.registry);
        std::thread::spawn(move || {
            let reg = discover_registry();
            if let Ok(mut slot) = registry.lock() {
                *slot = reg;
            }
        });
    }
    fn maybe_refresh(&self) {
        let stale = self.registry.lock().map(|r| r.scanned_at.is_none_or(|t| t.elapsed() > Duration::from_secs(30))).unwrap_or(true);
        if stale {
            self.kick_refresh();
        }
    }
    pub fn refresh_apps(&self) {
        let reg = discover_registry();
        if let Ok(mut slot) = self.registry.lock() {
            *slot = reg;
        }
    }
    fn snapshot(&self) -> (Vec<AppEntry>, HashMap<String, LaunchInfo>) {
        self.maybe_refresh();
        if self.scanning.load(Ordering::Acquire) {
            // first scan still running: give it a moment so the first "open" sees the Start menu
            let until = Instant::now() + Duration::from_millis(800);
            while self.scanning.load(Ordering::Acquire) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        let reg = self.registry.lock().unwrap();
        (snapshot(&reg), reg.launches.clone())
    }
    fn view_origin(&self) -> (f64, f64) {
        let v = view_rect();
        (v.x, v.y)
    }
    fn to_local(&self, r: Rect) -> Rect {
        let (ox, oy) = self.view_origin();
        Rect { x: r.x - ox, y: r.y - oy, w: r.w, h: r.h }
    }
    fn to_global_rect(&self, r: Rect) -> Rect {
        let (ox, oy) = self.view_origin();
        Rect { x: r.x + ox, y: r.y + oy, w: r.w, h: r.h }
    }
    fn to_global_point(&self, x: f64, y: f64) -> (i32, i32) {
        let (ox, oy) = self.view_origin();
        ((x + ox).round() as i32, (y + oy).round() as i32)
    }
    pub fn platform(&self) -> Platform {
        Platform::Windows
    }
    pub fn rect(&self, id: u64) -> Option<Rect> {
        match self.uia.ask(Req::Rect { id }, Duration::from_millis(700)).ok()? {
            Resp::Rect(Some(r)) => Some(self.to_local(r)),
            _ => None,
        }
    }
    pub fn menu_rect(&self, path: &str) -> Option<Rect> {
        match self.uia.ask(Req::MenuRect { path: path.to_string() }, Duration::from_millis(500)).ok()? {
            Resp::MenuRect(Some(r)) => Some(self.to_local(r)),
            _ => None,
        }
    }
    pub fn mouse(&self) -> (f64, f64) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let (ox, oy) = self.view_origin();
        (pt.x as f64 - ox, pt.y as f64 - oy)
    }
    pub fn window_rect(&self) -> Option<Rect> {
        let h = target_hwnd()?;
        rect_of_window(h).map(|r| self.to_local(r))
    }
    pub fn place(&self, a: &Act) -> Option<Rect> {
        let window = self.window_rect();
        let own = || -> Option<Rect> {
            match a {
                Act::Type(..) | Act::Key(..) => {
                    let r = match self.uia.ask(Req::FocusedRect, Duration::from_millis(400)).ok()? {
                        Resp::FocusedRect(r) => r?,
                        _ => return None,
                    };
                    let r = self.to_local(r);
                    window.map(|w| {
                        let x = r.x.max(w.x);
                        let y = r.y.max(w.y);
                        let ww = ((r.x + r.w).min(w.x + w.w) - x).max(0.0);
                        let hh = ((r.y + r.h).min(w.y + w.h) - y).max(0.0);
                        Rect { x, y, w: ww, h: hh }
                    })
                }
                Act::Menu(path) => self.menu_rect(path),
                _ => None,
            }
        };
        let there = own().filter(|r| r.w > 0.0 && r.h > 0.0);
        there.or(window.filter(|_| !matches!(a, Act::Open(_)))).or_else(|| {
            let (x, y) = self.mouse();
            Some(Rect { x, y, w: 0.0, h: 0.0 })
        })
    }
    pub fn screen(&self) -> Option<Screen> {
        remember_foreground();
        let view = view_rect();
        let (entries, launches) = self.snapshot();
        let mut apps: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for want_running in [true, false] {
            for e in entries.iter().filter(|e| e.running == want_running) {
                let name = e.display_name().to_string();
                let key = norm_app(&name);
                if !key.is_empty() && seen.insert(key) {
                    apps.push(name);
                }
            }
        }
        let mut all_apps: Vec<String> = Vec::new();
        let mut all_seen = HashSet::new();
        for e in &entries {
            let name = e.display_name().to_string();
            let key = norm_app(&name);
            if !key.is_empty() && all_seen.insert(key) {
                all_apps.push(name);
            }
        }
        all_apps.sort_by_key(|s| s.to_lowercase());
        let mut s = Screen { apps, all_apps, app_entries: entries.clone(), size: (view.w, view.h), scale: 1.0, ..Default::default() };
        self.elevated.store(false, Ordering::Release);
        let Some(target) = target_hwnd() else { return Some(s); };
        s.title = window_title(target);
        let exe = exe_of_pid(pid_of(target)).unwrap_or_default();
        let app_entry = entries.iter().find(|e| {
            let t = entry_target(&e.id, e, &launches);
            entry_matches_exe(e, t, &exe)
        });
        s.app = app_entry.map(|e| e.display_name().to_string()).unwrap_or_else(|| if exe.is_empty() { s.title.clone() } else { stem(&exe) });
        if is_uac_foreground() {
            self.elevated.store(true, Ordering::Release);
            return Some(s);
        }
        if process_elevated(pid_of(target)) && !self_elevated() {
            self.elevated.store(true, Ordering::Release);
            return Some(s);
        }
        let hmenus = hmenu_menus(target);
        let resp = self.uia.ask(Req::Screen { hwnd: hval(target), read_menus: hmenus.is_empty() }, Duration::from_millis(2200));
        if let Ok(Resp::Screen(data)) = resp {
            if data.denied {
                self.elevated.store(true, Ordering::Release);
                return Some(s);
            }
            s.items = data.items;
            s.menus = if hmenus.is_empty() { data.menus } else { hmenus };
            s.dialog = data.dialog || class_name(target) == "#32770";
        }
        Some(s)
    }
    pub fn menus(&self) -> Option<Vec<String>> {
        let h = target_hwnd()?;
        let hm = hmenu_menus(h);
        if !hm.is_empty() {
            return Some(hm);
        }
        match self.uia.ask(Req::Menus { hwnd: hval(h) }, Duration::from_millis(2200)).ok()? {
            Resp::Menus(v) => Some(v),
            _ => None,
        }
    }
    pub fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32, own: &[Rect]) -> Result<String, String> {
        let view = view_rect();
        let (ox, oy) = (view.x as i32, view.y as i32);
        let (vw, vh) = (view.w as i32, view.h as i32);
        let (cx, cy, cw, ch) = match part {
            Some([x, y, pw, ph]) => {
                let x = x.max(0.0) as i32;
                let y = y.max(0.0) as i32;
                let ww = (pw.max(1.0) as i32).min(vw - x).max(1);
                let hh = (ph.max(1.0) as i32).min(vh - y).max(1);
                (ox + x, oy + y, ww, hh)
            }
            None => (ox, oy, vw, vh),
        };
        let mut pic = capture_rect(cx, cy, cw, ch)?;
        if pic.looks_black() {
            std::thread::sleep(Duration::from_millis(180));
            pic = capture_rect(cx, cy, cw, ch)?;
        }
        // Swooplet's own windows are excluded from capture (SetWindowDisplayAffinity) and covered as a second guard.
        for r in own {
            let g = self.to_global_rect(*r);
            pic.cover((g.x as i32 - cx) as i64, (g.y as i32 - cy) as i64, g.w as i64, g.h as i64);
        }
        // Password fields never appear in a picture.
        if let Ok(Resp::Rects(list)) = self.uia.ask(Req::PasswordRects, Duration::from_millis(500)) {
            for r in list {
                pic.black((r.x as i32 - cx) as i64, (r.y as i32 - cy) as i64, r.w as i64, r.h as i64);
            }
        }
        let out = pic.resize(w.max(1) as usize, h.max(1) as usize);
        Ok(base64(&out.jpeg(90)?))
    }
    pub fn glance(&self, want: &str) -> Result<Vec<u8>, String> {
        let nums: Vec<f64> = want.split(',').filter_map(|n| n.trim().parse().ok()).collect();
        let view = if nums.len() == 4 {
            Rect { x: nums[0], y: nums[1], w: nums[2], h: nums[3] }
        } else {
            view_rect()
        };
        let pic = capture_rect(view.x as i32, view.y as i32, view.w as i32, view.h as i32)?;
        let h = ((1440.0 * view.h / view.w.max(1.0)).round() as usize).max(1);
        pic.resize(1440, h).jpeg(70)
    }
    fn check_elevated(&self, a: &Act) -> Result<(), String> {
        if is_uac_foreground() {
            return Err("Windows is asking for administrator permission (UAC). Swooplet cannot answer that; please answer it yourself.".into());
        }
        if self.elevated.load(Ordering::Acquire) && !matches!(a, Act::Open(_)) {
            return Err("This window runs as administrator, so Swooplet cannot control it. Close it and run the app without administrator rights.".into());
        }
        if let Some(h) = target_hwnd() {
            if process_elevated(pid_of(h)) && !self_elevated() && !matches!(a, Act::Open(_)) {
                return Err("This window runs as administrator, so Swooplet cannot control it. Close it and run the app without administrator rights.".into());
            }
        }
        Ok(())
    }
    pub fn act(&self, a: &Act) -> Result<(), String> {
        self.check_elevated(a)?;
        // If Swooplet's own popup has the keyboard, give it back to the app that is being worked in.
        if !matches!(a, Act::Open(_)) && !is_uac_foreground() {
            let fg = unsafe { GetForegroundWindow() };
            if !fg.0.is_null() && pid_of(fg) == unsafe { GetCurrentProcessId() } {
                if let Some(t) = target_hwnd() {
                    activate_window(t);
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        }
        let r = self.do_it(a);
        if r.is_err() {
            // never leave a key or mouse button held after a failed step
            release_held_input();
        }
        if matches!(a, Act::Key(..) | Act::Type(..)) {
            // cached menus may change when text is selected
        }
        r
    }
    fn spot(&self, s: &Spot) -> Result<(f64, f64), String> {
        match s {
            Spot::At(x, y) => Ok((*x, *y)),
            Spot::Row(r) => self.rect(r.id).map(|r| r.middle()).ok_or_else(|| "I lost sight of that".to_string()),
        }
    }
    fn covered_by_other(&self, local_x: f64, local_y: f64, target: HWND) -> bool {
        let (gx, gy) = self.to_global_point(local_x, local_y);
        unsafe {
            let hit = WindowFromPoint(POINT { x: gx, y: gy });
            if hit.0.is_null() {
                return false;
            }
            let root = GetAncestor(hit, GA_ROOT);
            if root == target || hit == target {
                return false;
            }
            let cls = class_name(root);
            if cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" {
                return false;
            }
            if pid_of(root) == pid_of(target) {
                return false; // a popup/menu of the same app
            }
            true
        }
    }
    fn do_it(&self, a: &Act) -> Result<(), String> {
        match a {
            Act::Open(name) => {
                if name.starts_with("http://") || name.starts_with("https://") || name.starts_with("mailto:") {
                    return self.open_url(name);
                }
                self.open_app(name)
            }
            Act::Menu(path) => {
                let target = target_hwnd().ok_or("No app is open")?;
                if let Some(res) = hmenu_press(target, path) {
                    return res;
                }
                match self.uia.ask(Req::PressMenu { hwnd: hval(target), path: path.clone() }, Duration::from_millis(3000))? {
                    Resp::MenuPress(MenuPress::Done) => Ok(()),
                    Resp::MenuPress(MenuPress::ClickAt(r)) => {
                        let p = self.to_global_point(r.middle().0, r.middle().1);
                        let target = target_hwnd();
                        if let Some(t) = target {
                            if self.covered_by_other(r.middle().0, r.middle().1, t) {
                                return Err("Something else is covering that menu".into());
                            }
                        }
                        mouse_click_at(p.0, p.1, false, 1)
                    }
                    Resp::MenuPress(MenuPress::Err(e)) => Err(e),
                    _ => Err("The menu did not open".into()),
                }
            }
            Act::Click(how, spot) => {
                if *how == How::Show {
                    let (x, y) = self.spot(spot)?;
                    let p = self.to_global_point(x, y);
                    return move_pointer_smooth(p.0, p.1, 200);
                }
                if let Spot::Row(r) = spot {
                    let sem = self.uia.ask(Req::ClickRow { id: r.id, how: *how }, Duration::from_millis(1800));
                    match sem {
                        Ok(Resp::Click(true)) => return Ok(()),
                        Ok(Resp::Click(false)) => {}
                        Ok(Resp::Err(e)) => return Err(e),
                        Err(e) => return Err(e),
                        _ => {}
                    }
                }
                let (x, y) = self.spot(spot)?;
                if let Some(t) = target_hwnd() {
                    if self.covered_by_other(x, y, t) {
                        return Err("Something else is covering that place".into());
                    }
                }
                let p = self.to_global_point(x, y);
                match how {
                    How::Right => mouse_click_at(p.0, p.1, true, 1),
                    How::Double => mouse_click_at(p.0, p.1, false, 2),
                    _ => mouse_click_at(p.0, p.1, false, 1),
                }
            }
            Act::Move(spot) => {
                let (x, y) = self.spot(spot)?;
                let p = self.to_global_point(x, y);
                move_pointer_smooth(p.0, p.1, 180)
            }
            Act::Drag(from, to) => {
                let ((ax, ay), (bx, by)) = (self.spot(from)?, self.spot(to)?);
                let (a, b) = (self.to_global_point(ax, ay), self.to_global_point(bx, by));
                drag_from_to(a.0, a.1, b.0, b.1)
            }
            Act::Scroll(way, by) => self.scroll(way, *by),
            Act::Type(t, soft) => {
                // When the person has a text field, type into it; otherwise the focused app gets the keys.
                type_text(t, *soft)
            }
            Act::Key(k, n) => {
                if is_select_all(k) && !self.focused_field() {
                    let _ = press_keys("escape");
                    let _ = press_keys("right");
                    let _ = press_keys("left");
                    return Err("I did not select all: no text field has the keyboard, so that would have selected the whole page. Click the field first".into());
                }
                for _ in 0..(*n).max(1) {
                    press_keys(k)?;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Ok(())
            }
            Act::Set(r, v) => self.set(r, v),
            Act::Window(w) => self.window(w),
        }
    }
    fn focused_field(&self) -> bool {
        matches!(self.uia.ask(Req::FocusedField, Duration::from_millis(500)), Ok(Resp::Bool(true)))
    }
    fn scroll(&self, way: &str, by: u32) -> Result<(), String> {
        let target = target_hwnd().ok_or("There is no window to scroll")?;
        if by == 0 {
            let bottom = way == "bottom";
            let done = matches!(self.uia.ask(Req::ScrollEdge { hwnd: hval(target), bottom }, Duration::from_millis(900)), Ok(Resp::Bool(true)));
            if done {
                return Ok(());
            }
            return press_keys(if bottom { "ctrl+end" } else { "ctrl+home" });
        }
        let r = rect_of_window(target).ok_or("Nothing to scroll here")?;
        let (x, y) = self.to_global_point(r.middle().0, r.middle().1);
        wheel_at(x, y, way, by)
    }
    fn set(&self, r: &Row, v: &str) -> Result<(), String> {
        let outcome = self.uia.ask(Req::SetRow { id: r.id, value: v.to_string() }, Duration::from_millis(2500));
        match outcome {
            Ok(Resp::Set(SetOutcome::Done)) => Ok(()),
            Ok(Resp::Set(SetOutcome::Err(e))) => Err(e),
            Ok(Resp::Set(SetOutcome::NeedsKeys(rect))) => {
                let local = self.to_local(rect);
                // Verify focus before sending select-all: never select a whole page.
                let focused = matches!(self.uia.ask(Req::IsRowFocused { id: r.id }, Duration::from_millis(300)), Ok(Resp::Bool(true)));
                let mut ok = focused;
                if !ok {
                    let _ = self.uia.ask(Req::FocusRow { id: r.id }, Duration::from_millis(600));
                    std::thread::sleep(Duration::from_millis(60));
                    ok = matches!(self.uia.ask(Req::IsRowFocused { id: r.id }, Duration::from_millis(400)), Ok(Resp::Bool(true)));
                }
                if !ok {
                    let p = self.to_global_point(local.middle().0, local.middle().1);
                    mouse_click_at(p.0, p.1, false, 1)?;
                    let _ = self.uia.ask(Req::FocusRow { id: r.id }, Duration::from_millis(600));
                    std::thread::sleep(Duration::from_millis(80));
                    ok = matches!(self.uia.ask(Req::IsRowFocused { id: r.id }, Duration::from_millis(500)), Ok(Resp::Bool(true)));
                }
                if !ok {
                    let _ = press_keys("escape");
                    let _ = press_keys("right");
                    let _ = press_keys("left");
                    return Err(format!("I could not focus {}, so I selected nothing", r.name));
                }
                press_keys("ctrl+a")?;
                if v.is_empty() {
                    press_keys("delete")
                } else {
                    type_text(v, false)
                }
            }
            Ok(Resp::Err(e)) => Err(e),
            Err(e) => Err(e),
            _ => Err("That field did not answer".into()),
        }
    }
    fn window(&self, what: &str) -> Result<(), String> {
        if what == "next" {
            return press_keys("alt+tab");
        }
        let h = target_hwnd().ok_or("No window is open")?;
        unsafe {
            match what {
                "minimize" => {
                    let _ = ShowWindow(h, SW_MINIMIZE);
                    Ok(())
                }
                "close" => PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).map_err(|_| "This window did not close".to_string()),
                "screen" => {
                    let m = monitor_of_window(h).ok_or("No screen found")?;
                    let style = GetWindowLongPtrW(h, GWL_STYLE);
                    let mut r = RECT::default();
                    let _ = GetWindowRect(h, &mut r);
                    self.saved.lock().unwrap().insert(hval(h), (style, r));
                    let new_style = style & !((WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0 | WS_MINIMIZEBOX.0) as isize);
                    let _ = SetWindowLongPtrW(h, GWL_STYLE, new_style);
                    SetWindowPos(h, Some(HWND_TOPMOST), m.x as i32, m.y as i32, m.w as i32, m.h as i32, SWP_FRAMECHANGED | SWP_SHOWWINDOW).map_err(|_| "This window has no full screen".to_string())
                }
                "unscreen" => {
                    let saved = self.saved.lock().unwrap().remove(&hval(h));
                    if let Some((style, r)) = saved {
                        let _ = SetWindowLongPtrW(h, GWL_STYLE, style);
                        SetWindowPos(h, Some(HWND_TOPMOST).filter(|_| false), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_SHOWWINDOW).ok();
                        let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_SHOWWINDOW);
                        Ok(())
                    } else {
                        let _ = ShowWindow(h, SW_RESTORE);
                        Ok(())
                    }
                }
                "left" | "right" | "full" => {
                    if IsIconic(h).as_bool() {
                        let _ = ShowWindow(h, SW_RESTORE);
                    }
                    let m = monitor_of_window(h).ok_or("No screen found")?;
                    let half = if what == "full" { m.w } else { (m.w / 2.0).floor() };
                    let x = if what == "right" { m.x + m.w - half } else { m.x };
                    let (x, y, ww, hh) = (x.round() as i32, m.y.round() as i32, half.round() as i32, m.h.round() as i32);
                    let _ = ShowWindow(h, SW_RESTORE);
                    MoveWindow(h, x, y, ww, hh, true).map_err(|_| "This window does not change its size".to_string())?;
                    std::thread::sleep(Duration::from_millis(120));
                    let now = rect_of_window(h).ok_or("This window does not change its size")?;
                    let ok = (now.w - ww as f64).abs() <= 40.0 && (now.x - x as f64).abs() <= 40.0;
                    if ok { Ok(()) } else { Err("This window does not change its size".into()) }
                }
                other => Err(format!("I don't know how to arrange a window like that ({other})")),
            }
        }
    }
    pub fn media(&self, action: &str) -> Result<(), String> {
        let vk = match action.trim().to_ascii_lowercase().as_str() {
            "play" | "resume" | "pause" => VK_MEDIA_PLAY_PAUSE.0,
            "stop" => VK_MEDIA_STOP.0,
            "next" | "nexttrack" | "next_track" => VK_MEDIA_NEXT_TRACK.0,
            "previous" | "prev" | "previoustrack" | "previous_track" => VK_MEDIA_PREV_TRACK.0,
            other => return Err(format!("Unknown media action: {other}")),
        };
        send_inputs(&[input_key(vk, true, false), input_key(vk, false, false)])
    }
    pub fn begin(&self, beside: bool) {
        self.beside.store(beside, Ordering::Release);
        self.busy.store(beside, Ordering::Release);
    }
    pub fn end(&self) {
        self.busy.store(false, Ordering::Release);
        release_held_input();
    }
    pub fn settle(&self, go: &dyn Fn() -> bool) {
        let until = Instant::now() + Duration::from_millis(2500);
        std::thread::sleep(Duration::from_millis(160));
        let sign = || -> Option<(isize, u64)> {
            let h = target_hwnd()?;
            let sig = match self.uia.ask(Req::Signature { hwnd: hval(h) }, Duration::from_millis(400)).ok()? {
                Resp::Sig(s) => s,
                _ => 0,
            };
            Some((hval(h), sig))
        };
        let mut old = sign();
        while Instant::now() < until && go() {
            std::thread::sleep(Duration::from_millis(110));
            let new = sign();
            if new.is_some() && new == old {
                return;
            }
            old = new;
        }
    }
    pub fn default_handler(&self, scheme: &str) -> Option<String> {
        let scheme = scheme.trim().trim_end_matches(':').to_ascii_lowercase();
        if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.') {
            return None;
        }
        let mut cmd = None;
        if let Some(prog) = reg_string(HKEY_CURRENT_USER, &format!("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\{scheme}\\UserChoice"), "ProgId") {
            cmd = reg_string(HKEY_CLASSES_ROOT, &format!("{prog}\\shell\\open\\command"), "");
        }
        if cmd.is_none() {
            cmd = reg_string(HKEY_CLASSES_ROOT, &format!("{scheme}\\shell\\open\\command"), "");
        }
        let cmd = cmd?;
        let exe = parse_command_exe(&cmd);
        if exe.is_empty() {
            return Some(cmd);
        }
        let (entries, launches) = self.snapshot();
        if let Some(e) = entries.iter().find(|e| {
            let t = entry_target(&e.id, e, &launches);
            entry_matches_exe(e, t, &exe)
        }) {
            return Some(e.stable_id().to_string());
        }
        Some(exe)
    }
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        let url = url.trim();
        if url.is_empty() {
            return Err("No address to open".into());
        }
        let valid = url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") || (url.contains("://") && !url.starts_with("://"));
        if !valid {
            return Err("That is not an address".into());
        }
        let before: HashSet<isize> = visible_windows().iter().map(|w| w.hwnd).collect();
        let op = wide("open");
        let wurl = wide(url);
        let h = unsafe { ShellExecuteW(None, PCWSTR(op.as_ptr()), PCWSTR(wurl.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        if (h.0 as isize) <= 32 {
            return Err("The address did not open".into());
        }
        // Bring the browser window to the front, so the person (and the screen reader) sees the page.
        let handler_exe = {
            let raw = self.default_handler("https").unwrap_or_default();
            let (entries, launches) = self.snapshot();
            if let Some(e) = entries.iter().find(|e| e.stable_id() == raw || e.id == raw) {
                entry_target(&e.id, e, &launches).to_string()
            } else {
                raw
            }
        };
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            let now = visible_windows();
            let found = now.iter().find(|w| !handler_exe.is_empty() && same_path(&w.exe, &handler_exe)).or_else(|| now.iter().find(|w| !before.contains(&w.hwnd) && !w.minimized));
            if let Some(w) = found {
                trace_line(format!("open_url window {:?} {:?}", w.title, w.exe));
                if activate_window(h_from(w.hwnd)) {
                    *LAST_FRONT.lock().unwrap() = w.hwnd;
                    std::thread::sleep(Duration::from_millis(200));
                    break;
                }
            }
        }
        Ok(())
    }
    fn resolve_target(&self, query: &str) -> Option<AppEntry> {
        let (entries, launches) = self.snapshot();
        let mut entry = resolve_in(&entries, &Registry { entries: entries.clone(), launches: launches.clone(), scanned_at: Some(Instant::now()) }, query);
        if entry.is_none() {
            self.refresh_apps();
            let (entries, launches) = self.snapshot();
            entry = resolve_in(&entries, &Registry { entries: entries.clone(), launches, scanned_at: Some(Instant::now()) }, query);
        }
        if let Some(e) = entry {
            return Some(e);
        }
        let q = query.trim().trim_matches('"');
        if Path::new(q).is_file() {
            let name = stem(q);
            return Some(AppEntry {
                id: format!("path:{}", q.to_ascii_lowercase()),
                names: vec![name],
                launch: q.to_string(),
                source: "path".into(),
                ..Default::default()
            });
        }
        // generic executable lookup in the Windows folders ("explorer", "notepad", "calc")
        let token = q.split_whitespace().collect::<Vec<_>>().join("");
        if !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            let mut dirs = Vec::new();
            if let Some(w) = std::env::var_os("WINDIR") {
                dirs.push(PathBuf::from(&w));
                dirs.push(PathBuf::from(&w).join("System32"));
            }
            for d in dirs {
                let p = d.join(format!("{token}.exe"));
                if p.is_file() {
                    let path = p.to_string_lossy().into_owned();
                    return Some(AppEntry {
                        id: format!("exe:{}", path.to_ascii_lowercase()),
                        names: vec![token.clone()],
                        launch: path,
                        source: "system".into(),
                        ..Default::default()
                    });
                }
            }
        }
        None
    }
    fn window_matches(&self, w: &WinInfo, entry: &AppEntry, launch: &LaunchInfo) -> bool {
        let name = norm_app(entry.display_name());
        let title = norm_app(&w.title);
        if !name.is_empty() && (title == name || title.starts_with(&name) || title.contains(&name)) {
            return true;
        }
        if !launch.target.is_empty() && Path::new(&launch.target).is_file() {
            if same_path(&launch.target, &w.exe) {
                return true;
            }
        }
        let stem_q = norm_app(&stem(&entry.launch));
        if !stem_q.is_empty() && !w.exe.is_empty() && norm_app(&stem(&w.exe)) == stem_q {
            return true;
        }
        if !launch.target.is_empty() {
            let target_stem = norm_app(&stem(&launch.target));
            if !target_stem.is_empty() && !w.exe.is_empty() && norm_app(&stem(&w.exe)) == target_stem {
                return true;
            }
        }
        false
    }
    fn open_app(&self, name: &str) -> Result<(), String> {
        let entry = self.resolve_target(name).ok_or_else(|| format!("{name} is not installed"))?;
        let display = entry.display_name().to_string();
        let launch = {
            let reg = self.registry.lock().unwrap();
            reg.launches.get(&entry.id).cloned().unwrap_or_else(|| LaunchInfo { target: entry.launch.clone(), args: String::new(), cwd: String::new() })
        };
        trace_line(format!("open_app name={name:?} -> id={:?} display={display:?} launch={:?} target={:?}", entry.id, entry.launch, launch.target));
        let windows = visible_windows();
        if let Some(w) = windows.iter().find(|w| self.window_matches(w, &entry, &launch)) {
            trace_line(format!("open_app existing window {:?} {:?}", w.title, w.exe));
            if activate_window(h_from(w.hwnd)) {
                *LAST_FRONT.lock().unwrap() = w.hwnd;
                return Ok(());
            }
            return Err(format!("{display} is open, but its window did not come to the front"));
        }
        let before: HashSet<isize> = windows.iter().map(|w| w.hwnd).collect();
        let launch_file = if entry.launch.to_ascii_lowercase().ends_with(".lnk") || entry.launch.to_ascii_lowercase().ends_with(".url") {
            entry.launch.clone()
        } else if !launch.target.is_empty() && Path::new(&launch.target).exists() {
            launch.target.clone()
        } else {
            entry.launch.clone()
        };
        let op = wide("open");
        let wfile = wide(&launch_file);
        let wargs = if entry.launch.to_ascii_lowercase().ends_with(".lnk") || entry.launch.to_ascii_lowercase().ends_with(".url") { wide("") } else { wide(&launch.args) };
        let wcwd = if launch.cwd.is_empty() { wide("") } else { wide(&launch.cwd) };
        let h = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(op.as_ptr()),
                PCWSTR(wfile.as_ptr()),
                if wargs.len() > 1 { PCWSTR(wargs.as_ptr()) } else { PCWSTR::null() },
                if wcwd.len() > 1 { PCWSTR(wcwd.as_ptr()) } else { PCWSTR::null() },
                SW_SHOWNORMAL,
            )
        };
        if (h.0 as isize) <= 32 {
            return Err(format!("{display} does not open"));
        }
        trace_line(format!("open_app ShellExecuteW file={launch_file:?}"));
        let until = Instant::now() + Duration::from_secs(18);
        let mut activated = None;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(180));
            let now = visible_windows();
            let found = now.iter().find(|w| self.window_matches(w, &entry, &launch));
            if let Some(w) = found {
                trace_line(format!("open_app new window {:?} {:?}", w.title, w.exe));
                activated = Some(w.hwnd);
                break;
            }
        }
        let Some(hw) = activated else {
            trace_line(format!("open_app no matching window; new windows: {:?}", visible_windows().iter().filter(|w| !before.contains(&w.hwnd)).map(|w| (w.title.clone(), w.exe.clone())).collect::<Vec<_>>()));
            return Err(format!("{display} did not open a window"));
        };
        std::thread::sleep(Duration::from_millis(250));
        if activate_window(h_from(hw)) {
            *LAST_FRONT.lock().unwrap() = hw;
            Ok(())
        } else {
            Err(format!("{display} opened, but its window did not come to the front"))
        }
    }
    pub fn app_name(&self, id: &str) -> Option<String> {
        let (entries, _) = self.snapshot();
        entries.iter().find(|e| e.stable_id() == id || e.id == id).map(|e| e.display_name().to_string())
    }
    pub fn release_held(&self) {
        release_held_input();
    }
    /// Visible top-level windows (not Swooplet's own): handle, title, executable path.
    pub fn windows(&self) -> Vec<(isize, String, String)> {
        visible_windows().into_iter().map(|w| (w.hwnd, w.title, w.exe)).collect()
    }
    /// Every visible top-level window with a title, including tool windows: handle, process, title, rect.
    pub fn all_windows(&self) -> Vec<(isize, u32, String, Rect)> {
        let mut out: Vec<(isize, u32, String, Rect)> = Vec::new();
        unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
            unsafe {
                let list = &mut *(lp.0 as *mut Vec<(isize, u32, String, Rect)>);
                if IsWindowVisible(h).as_bool() {
                    let title = window_title(h);
                    if !title.trim().is_empty() {
                        if let Some(r) = rect_of_window(h) {
                            list.push((hval(h), pid_of(h), title, r));
                        }
                    }
                }
            }
            BOOL(1)
        }
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
        }
        out
    }
    /// Reads one window through UI Automation by its handle, whatever is in front.
    pub fn window_screen(&self, hwnd: isize) -> Option<Screen> {
        let h = h_from(hwnd);
        let view = view_rect();
        let mut s = Screen { title: window_title(h), size: (view.w, view.h), scale: 1.0, ..Default::default() };
        let exe = exe_of_pid(pid_of(h)).unwrap_or_default();
        s.app = if exe.is_empty() { s.title.clone() } else { stem(&exe) };
        if let Ok(Resp::Screen(data)) = self.uia.ask(Req::Screen { hwnd, read_menus: true }, Duration::from_millis(2200)) {
            if data.denied {
                return Some(s);
            }
            s.items = data.items;
            s.menus = data.menus;
            s.dialog = data.dialog || class_name(h) == "#32770";
        }
        Some(s)
    }
    pub fn window_rect_of(&self, hwnd: isize) -> Option<Rect> {
        rect_of_window(h_from(hwnd)).map(|r| self.to_local(r))
    }
    pub fn activate_window(&self, hwnd: isize) -> bool {
        activate_window(h_from(hwnd))
    }
    pub fn probe_menu(&self, hwnd: isize) -> String {
        match self.uia.ask(Req::ProbeMenu { hwnd }, Duration::from_millis(2500)).ok() {
            Some(Resp::Text(t)) => t,
            _ => String::new(),
        }
    }
    /// Installed app entries matching a word (id, display name, launch, target) for tests.
    pub fn app_table(&self, needle: &str) -> Vec<(String, String, String, String)> {
        let (entries, launches) = self.snapshot();
        let n = needle.to_lowercase();
        entries
            .iter()
            .filter(|e| e.id.to_lowercase().contains(&n) || e.display_name().to_lowercase().contains(&n))
            .map(|e| (e.id.clone(), e.display_name().to_string(), e.launch.clone(), entry_target(&e.id, e, &launches).to_string()))
            .collect()
    }
    pub fn resolve_debug(&self, q: &str) -> Option<(String, String, String)> {
        let (entries, launches) = self.snapshot();
        let reg = Registry { entries: entries.clone(), launches: launches.clone(), scanned_at: Some(Instant::now()) };
        let e = resolve_in(&entries, &reg, q)?;
        Some((e.id.clone(), e.display_name().to_string(), entry_target(&e.id, &e, &launches).to_string()))
    }
    pub fn dump_tree(&self, hwnd: isize) -> String {
        match self.uia.ask(Req::DumpTree { hwnd }, Duration::from_millis(1800)).ok() {
            Some(Resp::Text(t)) => t,
            _ => String::new(),
        }
    }
    pub fn scroll_percent_of(&self, hwnd: isize) -> Option<f64> {
        match self.uia.ask(Req::ScrollPercent { hwnd }, Duration::from_millis(900)).ok()? {
            Resp::Percent(p) => p,
            _ => None,
        }
    }
    pub fn view_size(&self) -> (f64, f64) {
        let v = view_rect();
        (v.w, v.h)
    }
}
fn parse_command_exe(cmd: &str) -> String {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    let lower = cmd.to_ascii_lowercase();
    if let Some(i) = lower.find(".exe") {
        return cmd[..i + 4].trim().trim_matches('"').to_string();
    }
    cmd.split_whitespace().next().unwrap_or("").trim_matches('"').to_string()
}

// ---------- the Tauri side: windows that float, and the host interface ----------

pub fn float(w: &WebviewWindow) {
    let x = w.clone();
    let _ = w.run_on_main_thread(move || {
        if let Ok(h) = x.hwnd() {
            unsafe {
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
                let ex = (ex | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
                let _ = SetWindowLongPtrW(h, GWL_EXSTYLE, ex);
            }
        }
    });
}
/// Shows a window. `key`: what is typed goes to it; false keeps the app in front and does not steal focus.
pub fn show(w: &WebviewWindow, key: bool) {
    let x = w.clone();
    let _ = w.run_on_main_thread(move || {
        let hwnd = x.hwnd().ok();
        let prev = unsafe { GetForegroundWindow() };
        if key {
            remember_foreground();
        }
        let _ = x.show();
        if let Some(h) = hwnd {
            unsafe {
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
                if key {
                    let _ = ShowWindow(h, SW_SHOW);
                    let _ = x.set_focus();
                    let _ = SetForegroundWindow(h);
                    let _ = SetFocus(Some(h));
                } else {
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    if !prev.0.is_null() && prev != h && pid_of(prev) != GetCurrentProcessId() {
                        let _ = SetForegroundWindow(prev);
                    }
                }
            }
        }
    });
}
pub fn permissions() -> (bool, bool) {
    (true, true)
}
pub fn ask_permission(_: &str) {}
pub fn glance(want: &str) -> Result<Vec<u8>, String> {
    let core = Core::new();
    core.glance(want)
}

pub struct Native {
    app: AppHandle,
    core: Core,
}
impl Native {
    pub fn new(app: AppHandle) -> Self {
        let core = Core::new();
        // mark existing Swooplet windows so screenshots never contain them
        for (_label, w) in app.webview_windows() {
            if let Ok(h) = w.hwnd() {
                unsafe {
                    let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
                }
            }
        }
        Native { app, core }
    }
    fn own_rects(&self) -> Vec<Rect> {
        let (ox, oy) = self.core.view_origin();
        self.app
            .webview_windows()
            .into_iter()
            .filter(|(label, _)| !label.starts_with("cursor-"))
            .map(|(_, w)| w)
            .filter(|w| w.is_visible().unwrap_or(false))
            .filter_map(|w| w.outer_position().ok().zip(w.outer_size().ok()))
            .map(|(p, s)| Rect { x: p.x as f64 - ox, y: p.y as f64 - oy, w: s.width as f64, h: s.height as f64 })
            .collect()
    }
    pub fn platform(&self) -> Platform {
        Platform::Windows
    }
    pub fn rect(&self, id: u64) -> Option<Rect> {
        self.core.rect(id)
    }
    pub fn menu_rect(&self, path: &str) -> Option<Rect> {
        self.core.menu_rect(path)
    }
    pub fn mouse(&self) -> (f64, f64) {
        self.core.mouse()
    }
    pub fn window_rect(&self) -> Option<Rect> {
        self.core.window_rect()
    }
    pub fn place(&self, a: &Act) -> Option<Rect> {
        self.core.place(a)
    }
    pub fn screen(&self) -> Option<Screen> {
        self.core.screen()
    }
    pub fn menus(&self) -> Option<Vec<String>> {
        self.core.menus()
    }
    pub fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32) -> Result<String, String> {
        self.core.shot(part, w, h, &self.own_rects())
    }
    pub fn media(&self, action: &str) -> Result<(), String> {
        self.core.media(action)
    }
    pub fn act(&self, a: &Act) -> Result<(), String> {
        self.core.act(a)
    }
    pub fn begin(&self, beside: bool) {
        self.core.begin(beside);
    }
    pub fn end(&self) {
        self.core.end();
    }
    pub fn settle(&self, go: &dyn Fn() -> bool) {
        self.core.settle(go)
    }
    pub fn default_handler(&self, scheme: &str) -> Option<String> {
        self.core.default_handler(scheme)
    }
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        self.core.open_url(url)
    }
    pub fn refresh_apps(&self) {
        self.core.refresh_apps()
    }
    pub fn app_name(&self, id: &str) -> Option<String> {
        self.core.app_name(id)
    }
    pub fn focused_field(&self) -> bool {
        self.core.focused_field()
    }
    pub fn release_held(&self) {
        self.core.release_held();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_resize_and_mask() {
        let p = Picture { w: 40, h: 20, rgb: (0..20).flat_map(|_| (0..40).flat_map(|x| if x < 20 { [200, 0, 0] } else { [0, 100, 0] })).collect() };
        let s = p.resize(10, 5);
        assert_eq!((s.rgb.len(), s.rgb[0], s.rgb[27]), (150, 200, 0));
        let mut q = Picture { w: 4, h: 4, rgb: vec![255; 4 * 4 * 3] };
        q.black(1, 1, 2, 2);
        assert_eq!(q.rgb[(1 * 4 + 1) * 3], 0);
        assert_eq!(q.rgb[0], 255);
        let mut c = Picture { w: 3, h: 4, rgb: (0..4).flat_map(|y| [y * 10; 9]).collect() };
        c.cover(1, 2, 9, 9);
        assert_eq!((c.rgb[2 * 9], c.rgb[2 * 9 + 3], c.rgb[3 * 9 + 8]), (20, 10, 10));
    }
    #[test]
    fn keys_and_chords() {
        assert!(knows_key("ctrl+shift+t"));
        assert!(knows_key("enter"));
        assert!(!knows_key("notakey"));
        let (mods, main) = chord("ctrl+a").unwrap();
        assert_eq!(mods, vec![0x11]);
        assert_eq!(main, 0x41);
        let (mods, main) = chord("?").unwrap();
        assert!(mods.contains(&0x10));
        assert_eq!(main, 0xBF);
        assert!(chord("ctrl+notakey").is_err());
    }
    #[test]
    fn app_names_resolve_generically() {
        let reg = Registry::default();
        let entries = vec![
            AppEntry { id: "a".into(), names: vec!["Microsoft Edge".into()], launch: "C:\\x\\msedge.exe".into(), ..Default::default() },
            AppEntry { id: "b".into(), names: vec!["Notepad".into()], launch: "C:\\Windows\\notepad.exe".into(), ..Default::default() },
        ];
        assert_eq!(resolve_in(&entries, &reg, "edge").map(|e| e.id), Some("a".into()));
        assert_eq!(resolve_in(&entries, &reg, "notepad").map(|e| e.id), Some("b".into()));
        assert!(resolve_in(&entries, &reg, "nothing at all").is_none());
    }
    #[test]
    fn command_lines_give_their_exe() {
        assert_eq!(parse_command_exe("\"C:\\Program Files\\Edge\\msedge.exe\" --new-window"), "C:\\Program Files\\Edge\\msedge.exe");
        assert_eq!(parse_command_exe("C:\\Windows\\System32\\notepad.exe %1"), "C:\\Windows\\System32\\notepad.exe");
    }
}
