//! Native Win32 + GDI+ + DWM dark installer GUI for `hexu-installer.exe`.
//!
//! Follows the dark palette and voice rules in `brand/docs/brand/BRAND.md`:
//! - Deep navy-slate surfaces (`#03060d` page, `#070c18` ground, `#0d1527` pane, `#18223c` raised)
//! - Crisp ink (`#edf1fa`) and quiet (`#a3afc8`) typography with ClearType rendering
//! - Single amber accent (`#f59e0b` / `#ffb41f`) per view for the logo cursor and active CTA or progress
//! - Exact vector hexu hexagon + lowercase `h` + amber cursor + Archivo wordmark drawn via GDI+ paths

use super::{
    Args, Component, InstallConfig, InstallOutcome, ProgressEvent, StepStatus, format_transfer,
    launch_ui, run_install,
};
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Dwm::{
            DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
        },
        Gdi::{
            BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            EndPaint, InvalidateRect, PAINTSTRUCT, SRCCOPY, SelectObject, UpdateWindow,
        },
        GdiPlus::{
            FillModeAlternate, FillModeWinding, FontStyleBold, FontStyleRegular, GdipAddPathArc,
            GdipAddPathBezier, GdipAddPathLine, GdipClosePathFigure, GdipCreateFont,
            GdipCreateFontFamilyFromName, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1,
            GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
            GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
            GdipDeleteStringFormat, GdipDrawArc, GdipDrawEllipse, GdipDrawLine, GdipDrawPath,
            GdipDrawString, GdipFillEllipse, GdipFillPath, GdipFillRectangle, GdipGraphicsClear,
            GdipRestoreGraphics, GdipSaveGraphics, GdipScaleWorldTransform,
            GdipSetSmoothingMode, GdipSetStringFormatAlign,
            GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming, GdipSetTextRenderingHint,
            GdipStartPathFigure, GdipTranslateWorldTransform, GdiplusShutdown, GdiplusStartup,
            GdiplusStartupInput, GpBrush, GpFont, GpFontFamily, GpGraphics, GpPath, GpPen,
            GpStringFormat, MatrixOrderPrepend, RectF, SmoothingModeAntiAlias,
            StringAlignmentCenter, StringAlignmentFar, StringAlignmentNear,
            StringFormatFlagsNoWrap, StringTrimmingEllipsisCharacter, StringTrimmingEllipsisPath,
            TextRenderingHintClearTypeGridFit, UnitPixel,
        },
    },
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        LibraryLoader::GetModuleHandleW,
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
        Input::KeyboardAndMouse::{
            GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN,
            VK_SPACE, VK_TAB,
        },
        Shell::{
            BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW,
            SHGetPathFromIDListW,
        },
        WindowsAndMessaging::{
            CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW,
            GetWindowLongPtrW, IDC_ARROW, IDC_HAND, IMAGE_ICON, KillTimer, LoadCursorW,
            LoadImageW, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SPI_GETWORKAREA,
            SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor, SetTimer, SetWindowLongPtrW,
            SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage,
            WM_APP, WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN,
            WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR,
            WM_SETICON, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED,
            WS_SYSMENU,
        },
    },
};

const LOGICAL_W: f32 = 540.0;
const LOGICAL_H: f32 = 446.0;

const WM_INSTALL_EVENT: u32 = WM_APP + 1;
const WM_INSTALL_DONE: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_ANIM: usize = 1;
const CF_UNICODETEXT: u32 = 13;

// BRAND.md dark theme ARGB palette
const COL_PAGE: u32 = 0xFF03_060D;
const COL_GROUND: u32 = 0xFF07_0C18;
const COL_PANE: u32 = 0xFF0D_1527;
const COL_RAISED: u32 = 0xFF18_223C;
const COL_RAISED_HOVER: u32 = 0xFF22_3052;
const COL_INK: u32 = 0xFFED_F1FA;
const COL_QUIET: u32 = 0xFFA3_AFC8;
const COL_MUTED: u32 = 0xFF5D_6B89;
const COL_LINE: u32 = 0xFF2A_3654;
const COL_AMBER: u32 = 0xFFF5_9E0B;
const COL_AMBER_HOVER: u32 = 0xFFFF_B41F;
const COL_AMBER_INK: u32 = 0xFF16_0C02;
const COL_LOGO_INK: u32 = 0xFF14_1518;
const COL_WHITE: u32 = 0xFFFF_FFFF;
const COL_GREEN: u32 = 0xFF22_C55E;
const COL_RED: u32 = 0xFFEF_4444;
const COL_FOCUS_RING: u32 = 0x99ED_F1FA;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonId {
    ChangeDir,
    Cancel,
    Install,
    Launch,
    Close,
    Retry,
    CopyError,
}

#[derive(Clone, Copy)]
struct RectLogical {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectLogical {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Clone, Copy)]
enum ButtonStyle {
    PrimaryAmber,
    Secondary,
    Compact,
}

struct Button {
    id: ButtonId,
    label: String,
    rect: RectLogical,
    style: ButtonStyle,
}

enum View {
    Welcome,
    Installing,
    Done(InstallOutcome),
    Error {
        message: String,
        hint: Option<String>,
        copied: bool,
    },
}

struct SharedWorkerState {
    events: Vec<ProgressEvent>,
    finished: Option<Result<InstallOutcome, (String, Option<String>, bool)>>,
}

struct AppState {
    hwnd: HWND,
    dpi: u32,
    args: Args,
    install_dir: PathBuf,
    view: View,
    headline: String,
    transfer_text: String,
    target_progress: f32,
    display_progress: f32,
    steps: [StepStatus; 4],
    buttons: Vec<Button>,
    hovered: Option<ButtonId>,
    pressed: Option<ButtonId>,
    focused: Option<ButtonId>,
    tracking_mouse: bool,
    anim_started: Instant,
    cancelled: Arc<AtomicBool>,
    worker_shared: Arc<Mutex<SharedWorkerState>>,
    exit_code: i32,
}

impl AppState {
    fn new(args: Args) -> Self {
        let config = InstallConfig::from_args(&args);
        Self {
            hwnd: ptr::null_mut(),
            dpi: 96,
            args,
            install_dir: config.prefix,
            view: View::Welcome,
            headline: "Preparing installation".into(),
            transfer_text: String::new(),
            target_progress: 0.0,
            display_progress: 0.0,
            steps: [
                StepStatus::Pending,
                StepStatus::Pending,
                StepStatus::Pending,
                StepStatus::Pending,
            ],
            buttons: Vec::new(),
            hovered: None,
            pressed: None,
            focused: Some(ButtonId::Install),
            tracking_mouse: false,
            anim_started: Instant::now(),
            cancelled: Arc::new(AtomicBool::new(false)),
            worker_shared: Arc::new(Mutex::new(SharedWorkerState {
                events: Vec::new(),
                finished: None,
            })),
            exit_code: 0,
        }
    }

    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    fn rebuild_buttons(&mut self) {
        self.buttons.clear();
        let footer_y = LOGICAL_H - 64.0;
        let btn_h = 38.0;
        match &self.view {
            View::Welcome => {
                self.buttons.push(Button {
                    id: ButtonId::ChangeDir,
                    label: "Change".into(),
                    rect: RectLogical {
                        x: LOGICAL_W - 24.0 - 20.0 - 74.0,
                        y: 308.0,
                        w: 74.0,
                        h: 30.0,
                    },
                    style: ButtonStyle::Compact,
                });
                self.buttons.push(Button {
                    id: ButtonId::Cancel,
                    label: "Cancel".into(),
                    rect: RectLogical {
                        x: LOGICAL_W - 24.0 - 144.0 - 10.0 - 96.0,
                        y: footer_y,
                        w: 96.0,
                        h: btn_h,
                    },
                    style: ButtonStyle::Secondary,
                });
                self.buttons.push(Button {
                    id: ButtonId::Install,
                    label: "Install hexu".into(),
                    rect: RectLogical {
                        x: LOGICAL_W - 24.0 - 144.0,
                        y: footer_y,
                        w: 144.0,
                        h: btn_h,
                    },
                    style: ButtonStyle::PrimaryAmber,
                });
            }
            View::Installing => {
                let cancelling = self.cancelled.load(Ordering::Relaxed);
                self.buttons.push(Button {
                    id: ButtonId::Cancel,
                    label: if cancelling { "Cancelling" } else { "Cancel" }.into(),
                    rect: RectLogical {
                        x: LOGICAL_W - 24.0 - 108.0,
                        y: footer_y,
                        w: 108.0,
                        h: btn_h,
                    },
                    style: ButtonStyle::Secondary,
                });
            }
            View::Done(outcome) => {
                if outcome.ui_exe.is_some() && !self.args.no_launch {
                    self.buttons.push(Button {
                        id: ButtonId::Close,
                        label: "Close".into(),
                        rect: RectLogical {
                            x: LOGICAL_W - 24.0 - 144.0 - 10.0 - 96.0,
                            y: footer_y,
                            w: 96.0,
                            h: btn_h,
                        },
                        style: ButtonStyle::Secondary,
                    });
                    self.buttons.push(Button {
                        id: ButtonId::Launch,
                        label: "Launch hexu".into(),
                        rect: RectLogical {
                            x: LOGICAL_W - 24.0 - 144.0,
                            y: footer_y,
                            w: 144.0,
                            h: btn_h,
                        },
                        style: ButtonStyle::PrimaryAmber,
                    });
                } else {
                    self.buttons.push(Button {
                        id: ButtonId::Close,
                        label: "Done".into(),
                        rect: RectLogical {
                            x: LOGICAL_W - 24.0 - 120.0,
                            y: footer_y,
                            w: 120.0,
                            h: btn_h,
                        },
                        style: ButtonStyle::PrimaryAmber,
                    });
                }
            }
            View::Error { copied, .. } => {
                self.buttons.push(Button {
                    id: ButtonId::CopyError,
                    label: if *copied { "Copied" } else { "Copy details" }.into(),
                    rect: RectLogical {
                        x: 24.0,
                        y: footer_y,
                        w: 118.0,
                        h: btn_h,
                    },
                    style: ButtonStyle::Secondary,
                });
                self.buttons.push(Button {
                    id: ButtonId::Close,
                    label: "Close".into(),
                    rect: RectLogical {
                        x: LOGICAL_W - 24.0 - 116.0 - 10.0 - 96.0,
                        y: footer_y,
                        w: 96.0,
                        h: btn_h,
                    },
                    style: ButtonStyle::Secondary,
                });
                self.buttons.push(Button {
                    id: ButtonId::Retry,
                    label: "Retry".into(),
                    rect: RectLogical {
                        x: LOGICAL_W - 24.0 - 116.0,
                        y: footer_y,
                        w: 116.0,
                        h: btn_h,
                    },
                    style: ButtonStyle::PrimaryAmber,
                });
            }
        }
        if let Some(foc) = self.focused
            && !self.buttons.iter().any(|b| b.id == foc)
        {
            self.focused = self.default_focus();
        }
    }

    fn default_focus(&self) -> Option<ButtonId> {
        match &self.view {
            View::Welcome => Some(ButtonId::Install),
            View::Installing => Some(ButtonId::Cancel),
            View::Done(outcome) => {
                if outcome.ui_exe.is_some() && !self.args.no_launch {
                    Some(ButtonId::Launch)
                } else {
                    Some(ButtonId::Close)
                }
            }
            View::Error { .. } => Some(ButtonId::Retry),
        }
    }

    fn start_install(&mut self) {
        self.view = View::Installing;
        self.headline = "Checking latest releases".into();
        self.transfer_text.clear();
        self.target_progress = 0.03;
        self.display_progress = 0.01;
        self.steps = [
            StepStatus::Pending,
            StepStatus::Pending,
            StepStatus::Pending,
            StepStatus::Pending,
        ];
        self.anim_started = Instant::now();
        self.cancelled = Arc::new(AtomicBool::new(false));
        self.worker_shared = Arc::new(Mutex::new(SharedWorkerState {
            events: Vec::new(),
            finished: None,
        }));
        self.focused = Some(ButtonId::Cancel);
        self.rebuild_buttons();
        unsafe {
            SetTimer(self.hwnd, TIMER_ANIM, 16, None);
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }

        let mut args = self.args.clone();
        args.dir = Some(self.install_dir.clone());
        let config = InstallConfig::from_args(&args);
        let cancel = Arc::clone(&self.cancelled);
        let shared = Arc::clone(&self.worker_shared);
        let hwnd_raw = self.hwnd as isize;

        thread::spawn(move || {
            let shared_ev = Arc::clone(&shared);
            let outcome = run_install(&config, &cancel, |event| {
                if let Ok(mut guard) = shared_ev.lock() {
                    guard.events.push(event);
                }
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_INSTALL_EVENT, 0, 0);
                }
            });
            let result = match outcome {
                Ok(ok) => Ok(ok),
                Err(err) => Err((err.message, err.hint, err.kind == "cancelled")),
            };
            if let Ok(mut guard) = shared.lock() {
                guard.finished = Some(result);
            }
            unsafe {
                PostMessageW(hwnd_raw as HWND, WM_INSTALL_DONE, 0, 0);
            }
        });
    }

    fn drain_worker_events(&mut self) {
        let events = if let Ok(mut guard) = self.worker_shared.lock() {
            std::mem::take(&mut guard.events)
        } else {
            return;
        };
        for event in events {
            match event {
                ProgressEvent::Headline(text) => self.headline = text,
                ProgressEvent::OverallPercent(pct) => {
                    self.target_progress = pct.clamp(0.0, 1.0);
                }
                ProgressEvent::Transfer {
                    downloaded,
                    total,
                    bytes_per_sec,
                } => {
                    self.transfer_text = format_transfer(downloaded, total, bytes_per_sec);
                }
                ProgressEvent::ClearTransfer => self.transfer_text.clear(),
                ProgressEvent::Step { component, status } => {
                    self.steps[component.index()] = status;
                }
            }
        }
    }

    fn handle_worker_done(&mut self) {
        self.drain_worker_events();
        let finished = if let Ok(mut guard) = self.worker_shared.lock() {
            guard.finished.take()
        } else {
            None
        };
        let Some(result) = finished else {
            return;
        };
        unsafe {
            KillTimer(self.hwnd, TIMER_ANIM);
        }
        match result {
            Ok(outcome) => {
                self.display_progress = 1.0;
                self.target_progress = 1.0;
                self.exit_code = 0;
                self.view = View::Done(outcome);
                self.focused = self.default_focus();
            }
            Err((_, _, true)) => {
                // Cancelled cleanly: return to Welcome screen.
                self.view = View::Welcome;
                self.focused = Some(ButtonId::Install);
            }
            Err((message, hint, false)) => {
                self.exit_code = 1;
                self.view = View::Error {
                    message,
                    hint,
                    copied: false,
                };
                self.focused = Some(ButtonId::Retry);
            }
        }
        self.rebuild_buttons();
        unsafe {
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }
    }

    fn activate_button(&mut self, id: ButtonId) {
        match id {
            ButtonId::ChangeDir => {
                if let Some(chosen) = browse_for_folder(self.hwnd) {
                    self.install_dir = chosen;
                    unsafe {
                        InvalidateRect(self.hwnd, ptr::null(), 0);
                    }
                }
            }
            ButtonId::Install | ButtonId::Retry => self.start_install(),
            ButtonId::Cancel => {
                if matches!(self.view, View::Installing) {
                    self.cancelled.store(true, Ordering::Relaxed);
                    self.headline = "Cancelling installation".into();
                    self.rebuild_buttons();
                    unsafe {
                        InvalidateRect(self.hwnd, ptr::null(), 0);
                    }
                } else {
                    unsafe {
                        DestroyWindow(self.hwnd);
                    }
                }
            }
            ButtonId::Launch => {
                if let View::Done(outcome) = &self.view
                    && let Some(ui_exe) = &outcome.ui_exe
                {
                    let _ = launch_ui(ui_exe);
                }
                unsafe {
                    DestroyWindow(self.hwnd);
                }
            }
            ButtonId::Close => unsafe {
                DestroyWindow(self.hwnd);
            },
            ButtonId::CopyError => {
                if let View::Error {
                    message,
                    hint,
                    copied,
                } = &mut self.view
                {
                    let full = match hint {
                        Some(h) => format!("{message}\n{h}"),
                        None => message.clone(),
                    };
                    if copy_to_clipboard(self.hwnd, &full) {
                        *copied = true;
                        self.rebuild_buttons();
                        unsafe {
                            InvalidateRect(self.hwnd, ptr::null(), 0);
                        }
                    }
                }
            }
        }
    }

    fn cycle_focus(&mut self, backwards: bool) {
        if self.buttons.is_empty() {
            return;
        }
        let next_idx = match self
            .focused
            .and_then(|id| self.buttons.iter().position(|b| b.id == id))
        {
            Some(idx) if backwards => (idx + self.buttons.len() - 1) % self.buttons.len(),
            Some(idx) => (idx + 1) % self.buttons.len(),
            None => 0,
        };
        self.focused = Some(self.buttons[next_idx].id);
        unsafe {
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }
    }
}

pub fn run_gui(args: &Args) -> i32 {
    unsafe {
        let com_ok = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        let mut gdiplus_token: usize = 0;
        let startup = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        if GdiplusStartup(&mut gdiplus_token, &startup, ptr::null_mut()) != 0 {
            if com_ok {
                CoUninitialize();
            }
            return super::run_headless(args);
        }

        let hinstance = GetModuleHandleW(ptr::null());
        let class_name = wide("HexuInstallerWindowClass");
        let icon_big = LoadImageW(hinstance, 1usize as *const u16, IMAGE_ICON, 32, 32, 0);
        let icon_small = LoadImageW(hinstance, 1usize as *const u16, IMAGE_ICON, 16, 16, 0);

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon_big,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: icon_small,
        };
        RegisterClassExW(&wc);

        let mut state = Box::new(AppState::new(args.clone()));
        state.rebuild_buttons();
        let state_ptr = Box::into_raw(state);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let title = wide("hexu installer");

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            0,
            0,
            LOGICAL_W as i32,
            LOGICAL_H as i32,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            state_ptr as *const c_void,
        );
        if hwnd.is_null() {
            let _ = Box::from_raw(state_ptr);
            GdiplusShutdown(gdiplus_token);
            if com_ok {
                CoUninitialize();
            }
            return super::run_headless(args);
        }

        let state_ref = &mut *state_ptr;
        state_ref.hwnd = hwnd;
        let dpi = GetDpiForWindow(hwnd);
        state_ref.dpi = if dpi == 0 { 96 } else { dpi };

        apply_dark_chrome(hwnd);
        if !icon_big.is_null() {
            PostMessageW(hwnd, WM_SETICON, 1, icon_big as LPARAM);
        }
        if !icon_small.is_null() {
            PostMessageW(hwnd, WM_SETICON, 0, icon_small as LPARAM);
        }

        position_centered(hwnd, state_ref.dpi, style);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let final_state = Box::from_raw(state_ptr);
        let code = final_state.exit_code;
        GdiplusShutdown(gdiplus_token);
        if com_ok {
            CoUninitialize();
        }
        code
    }
}

unsafe fn apply_dark_chrome(hwnd: HWND) {
    let dark: i32 = 1;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    // Fallback attribute ID 19 for Windows 10 1903/1909 builds.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            19,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    let corner: i32 = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corner as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    // BGR COLORREF for #03060d (page background) so the titlebar blends seamlessly.
    let caption_color: COLORREF = 0x000D_0603;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR as u32,
            (&caption_color as *const COLORREF).cast(),
            std::mem::size_of::<COLORREF>() as u32,
        )
    };
    let text_color: COLORREF = 0x00FA_F1ED;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR as u32,
            (&text_color as *const COLORREF).cast(),
            std::mem::size_of::<COLORREF>() as u32,
        )
    };
}

unsafe fn position_centered(hwnd: HWND, dpi: u32, style: u32) {
    let scale = dpi as f32 / 96.0;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (LOGICAL_W * scale).round() as i32,
        bottom: (LOGICAL_H * scale).round() as i32,
    };
    unsafe {
        AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi);
        let win_w = rect.right - rect.left;
        let win_h = rect.bottom - rect.top;
        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        let x = work.left + ((work.right - work.left) - win_w) / 2;
        let y = work.top + ((work.bottom - work.top) - win_h) / 2;
        SetWindowPos(hwnd, ptr::null_mut(), x, y, win_w, win_h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_NCCREATE {
            let cs = lparam
                as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;

        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint_window(hwnd, state);
                0
            }
            WM_TIMER => {
                if wparam == TIMER_ANIM {
                    let delta = state.target_progress - state.display_progress;
                    if delta.abs() > 0.001 {
                        state.display_progress += delta * 0.18;
                    } else {
                        state.display_progress = state.target_progress;
                    }
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                0
            }
            WM_INSTALL_EVENT => {
                state.drain_worker_events();
                InvalidateRect(hwnd, ptr::null(), 0);
                0
            }
            WM_INSTALL_DONE => {
                state.handle_worker_done();
                0
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam & 0xFFFF) as u32;
                if new_dpi > 0 {
                    state.dpi = new_dpi;
                }
                let suggested = lparam as *const RECT;
                if !suggested.is_null() {
                    let r = &*suggested;
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                0
            }
            WM_MOUSEMOVE => {
                if !state.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    state.tracking_mouse = true;
                }
                let (lx, ly) = logical_point(lparam, state.scale());
                let new_hover = state
                    .buttons
                    .iter()
                    .find(|b| b.rect.contains(lx, ly))
                    .map(|b| b.id);
                if new_hover != state.hovered {
                    state.hovered = new_hover;
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                0
            }
            WM_MOUSELEAVE => {
                state.tracking_mouse = false;
                if state.hovered.is_some() || state.pressed.is_some() {
                    state.hovered = None;
                    state.pressed = None;
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                0
            }
            WM_SETCURSOR => {
                if (lparam & 0xFFFF) == 1 {
                    let cursor = if state.hovered.is_some() {
                        LoadCursorW(ptr::null_mut(), IDC_HAND)
                    } else {
                        LoadCursorW(ptr::null_mut(), IDC_ARROW)
                    };
                    SetCursor(cursor);
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_LBUTTONDOWN => {
                let (lx, ly) = logical_point(lparam, state.scale());
                let hit = state
                    .buttons
                    .iter()
                    .find(|b| b.rect.contains(lx, ly))
                    .map(|b| b.id);
                state.pressed = hit;
                if let Some(id) = hit {
                    state.focused = Some(id);
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                0
            }
            WM_LBUTTONUP => {
                let (lx, ly) = logical_point(lparam, state.scale());
                let hit = state
                    .buttons
                    .iter()
                    .find(|b| b.rect.contains(lx, ly))
                    .map(|b| b.id);
                let pressed = state.pressed.take();
                InvalidateRect(hwnd, ptr::null(), 0);
                if let (Some(a), Some(b)) = (pressed, hit)
                    && a == b
                {
                    state.activate_button(a);
                }
                0
            }
            WM_KEYDOWN => {
                let vk = wparam as u16;
                if vk == VK_TAB {
                    let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
                    state.cycle_focus(shift);
                    return 0;
                }
                if vk == VK_RETURN || vk == VK_SPACE {
                    if let Some(id) = state.focused.or_else(|| state.default_focus()) {
                        state.activate_button(id);
                    }
                    return 0;
                }
                if vk == VK_ESCAPE {
                    match state.view {
                        View::Welcome | View::Done(_) | View::Error { .. } => {
                            DestroyWindow(hwnd);
                        }
                        View::Installing => {
                            state.activate_button(ButtonId::Cancel);
                        }
                    }
                    return 0;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                if matches!(state.view, View::Installing) {
                    state.cancelled.store(true, Ordering::Relaxed);
                }
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, TIMER_ANIM);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn logical_point(lparam: LPARAM, scale: f32) -> (f32, f32) {
    let x = (lparam & 0xFFFF) as i16 as f32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
    (x / scale, y / scale)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn browse_for_folder(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let title = wide("Select install folder for hexu");
        let mut bi: BROWSEINFOW = std::mem::zeroed();
        bi.hwndOwner = hwnd;
        bi.lpszTitle = title.as_ptr();
        bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
        CoTaskMemFree(pidl.cast());
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path = String::from_utf16_lossy(&buf[..len]);
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    }
}

fn copy_to_clipboard(hwnd: HWND, text: &str) -> bool {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return false;
        }
        EmptyClipboard();
        let w = wide(text);
        let bytes = w.len() * std::mem::size_of::<u16>();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem);
        if !dst.is_null() {
            ptr::copy_nonoverlapping(w.as_ptr(), dst.cast(), w.len());
            GlobalUnlock(hmem);
            SetClipboardData(CF_UNICODETEXT, hmem);
        }
        CloseClipboard();
        true
    }
}

unsafe fn paint_window(hwnd: HWND, state: &AppState) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);

        let mem_dc = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem_dc, bmp);

        let mut g: *mut GpGraphics = ptr::null_mut();
        if GdipCreateFromHDC(mem_dc, &mut g) == 0 && !g.is_null() {
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(g, TextRenderingHintClearTypeGridFit);
            let scale = state.scale();
            GdipScaleWorldTransform(g, scale, scale, MatrixOrderPrepend);
            GdipGraphicsClear(g, COL_PAGE);

            paint_scene(g, state);

            GdipDeleteGraphics(g);
        }

        BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem_dc);
        EndPaint(hwnd, &ps);
    }
}

unsafe fn paint_scene(g: *mut GpGraphics, state: &AppState) {
    unsafe {
        // Header: exact vector hexu lockup + version tag + subtitle.
        draw_hexu_lockup(g, 26.0, 22.0, 32.0);
        draw_text(
            g,
            super::VERSION,
            RectLogical {
                x: LOGICAL_W - 180.0,
                y: 30.0,
                w: 154.0,
                h: 20.0,
            },
            11.5,
            false,
            COL_MUTED,
            StringAlignmentFar,
            true,
            false,
        );

        let subtitle = match &state.view {
            View::Welcome => "A blazingly fast home for all your coding agents",
            View::Installing => "Downloading and verifying release assets",
            View::Done(_) => "Ready to launch",
            View::Error { .. } => "Installation stopped",
        };
        draw_text(
            g,
            subtitle,
            RectLogical {
                x: 26.0,
                y: 62.0,
                w: LOGICAL_W - 52.0,
                h: 22.0,
            },
            13.5,
            false,
            COL_QUIET,
            StringAlignmentNear,
            false,
            false,
        );

        // Main card surface (`pane`: #0d1527, 16 px radius).
        let card = RectLogical {
            x: 24.0,
            y: 96.0,
            w: LOGICAL_W - 48.0,
            h: 264.0,
        };
        fill_rounded_rect(g, card, 16.0, COL_PANE);

        match &state.view {
            View::Welcome => paint_welcome_card(g, state, card),
            View::Installing => paint_installing_card(g, state, card),
            View::Done(outcome) => paint_done_card(g, outcome, card),
            View::Error { message, hint, .. } => paint_error_card(g, message, hint.as_deref(), card),
        }

        // Render buttons.
        for btn in &state.buttons {
            let hovered = state.hovered == Some(btn.id);
            let pressed = state.pressed == Some(btn.id);
            let focused = state.focused == Some(btn.id);
            draw_button(g, btn, hovered, pressed, focused);
        }
    }
}

unsafe fn paint_welcome_card(g: *mut GpGraphics, state: &AppState, card: RectLogical) {
    unsafe {
        let pad = 20.0;
        let x = card.x + pad;
        let inner_w = card.w - pad * 2.0;

        draw_text(
            g,
            "What will be installed",
            RectLogical {
                x,
                y: card.y + 18.0,
                w: inner_w,
                h: 22.0,
            },
            14.5,
            true,
            COL_INK,
            StringAlignmentNear,
            false,
            false,
        );

        let items = [
            ("hexu", "Command line tool in bin"),
            ("hexu-ui", "Native desktop app"),
            ("hexud", "Background service when published for Windows"),
            ("Setup", "User PATH, Start Menu shortcut and bundled skills"),
        ];
        for (i, (name, desc)) in items.iter().enumerate() {
            let ry = card.y + 50.0 + (i as f32) * 32.0;
            // Subtle dot marker in quiet slate (amber stays reserved for cursor + Install CTA).
            fill_circle(g, x + 5.0, ry + 10.0, 3.0, COL_MUTED);
            draw_text(
                g,
                name,
                RectLogical {
                    x: x + 18.0,
                    y: ry,
                    w: 76.0,
                    h: 20.0,
                },
                13.0,
                true,
                COL_INK,
                StringAlignmentNear,
                false,
                false,
            );
            draw_text(
                g,
                desc,
                RectLogical {
                    x: x + 96.0,
                    y: ry,
                    w: inner_w - 96.0,
                    h: 20.0,
                },
                12.5,
                false,
                COL_QUIET,
                StringAlignmentNear,
                true,
                false,
            );
        }

        // Hairline divider.
        draw_line(g, x, card.y + 184.0, x + inner_w, card.y + 184.0, 1.0, COL_LINE);

        draw_text(
            g,
            "Install location",
            RectLogical {
                x,
                y: card.y + 193.0,
                w: inner_w,
                h: 18.0,
            },
            12.0,
            false,
            COL_QUIET,
            StringAlignmentNear,
            false,
            false,
        );

        // Sunken path field (`ground`: #070c18).
        let field = RectLogical {
            x,
            y: card.y + 212.0,
            w: inner_w - 86.0,
            h: 30.0,
        };
        fill_rounded_rect(g, field, 8.0, COL_GROUND);
        stroke_rounded_rect(g, field, 8.0, 1.0, COL_LINE);

        let dir_str = state.install_dir.to_string_lossy();
        draw_text(
            g,
            &dir_str,
            RectLogical {
                x: field.x + 10.0,
                y: field.y + 5.0,
                w: field.w - 20.0,
                h: 20.0,
            },
            12.0,
            false,
            COL_INK,
            StringAlignmentNear,
            true,
            true,
        );
    }
}

unsafe fn paint_installing_card(g: *mut GpGraphics, state: &AppState, card: RectLogical) {
    unsafe {
        let pad = 20.0;
        let x = card.x + pad;
        let inner_w = card.w - pad * 2.0;

        // Status headline + right-aligned transfer metrics.
        draw_text(
            g,
            &state.headline,
            RectLogical {
                x,
                y: card.y + 20.0,
                w: inner_w * 0.56,
                h: 22.0,
            },
            14.0,
            true,
            COL_INK,
            StringAlignmentNear,
            true,
            false,
        );

        let right_text = if !state.transfer_text.is_empty() {
            state.transfer_text.clone()
        } else {
            format!("{}%", (state.display_progress * 100.0).round() as u32)
        };
        draw_text(
            g,
            &right_text,
            RectLogical {
                x: x + inner_w * 0.52,
                y: card.y + 21.0,
                w: inner_w * 0.48,
                h: 20.0,
            },
            12.0,
            false,
            COL_QUIET,
            StringAlignmentFar,
            true,
            false,
        );

        // Smooth pill progress bar (single amber focus in this view).
        let track = RectLogical {
            x,
            y: card.y + 52.0,
            w: inner_w,
            h: 8.0,
        };
        fill_rounded_rect(g, track, 4.0, COL_GROUND);

        let elapsed = state.anim_started.elapsed().as_secs_f32();
        if state.target_progress < 0.05 {
            // Subtle sliding amber indicator while querying releases.
            let seg_w = track.w * 0.24;
            let phase = (elapsed * 0.85) % 1.0;
            let seg_x = track.x + (track.w - seg_w) * phase;
            fill_rounded_rect(
                g,
                RectLogical {
                    x: seg_x,
                    y: track.y,
                    w: seg_w,
                    h: track.h,
                },
                4.0,
                COL_AMBER,
            );
        } else {
            let fill_w = (track.w * state.display_progress.clamp(0.02, 1.0)).max(8.0);
            fill_rounded_rect(
                g,
                RectLogical {
                    x: track.x,
                    y: track.y,
                    w: fill_w,
                    h: track.h,
                },
                4.0,
                COL_AMBER,
            );
        }

        // Divider.
        draw_line(g, x, card.y + 76.0, x + inner_w, card.y + 76.0, 1.0, COL_LINE);

        for component in Component::ALL {
            let idx = component.index();
            let ry = card.y + 92.0 + (idx as f32) * 38.0;
            let status = &state.steps[idx];

            // Status glyph.
            let cx = x + 9.0;
            let cy = ry + 11.0;
            match status {
                StepStatus::Pending => {
                    stroke_circle(g, cx, cy, 6.0, 1.5, COL_LINE);
                }
                StepStatus::Active(_) | StepStatus::Verifying => {
                    stroke_circle(g, cx, cy, 6.5, 1.8, COL_LINE);
                    let start_deg = (elapsed * 300.0) % 360.0;
                    draw_spinner_arc(g, cx, cy, 6.5, start_deg, 110.0, 2.0, COL_AMBER);
                }
                StepStatus::Done(_) => {
                    fill_circle(g, cx, cy, 7.5, COL_GREEN);
                    draw_checkmark(g, cx, cy, 3.6, 1.8, COL_PAGE);
                }
                StepStatus::Skipped(_) => {
                    fill_circle(g, cx, cy, 7.0, COL_RAISED);
                    draw_line(g, cx - 3.0, cy, cx + 3.0, cy, 1.6, COL_QUIET);
                }
                StepStatus::Failed(_) => {
                    fill_circle(g, cx, cy, 7.5, COL_RED);
                    draw_cross(g, cx, cy, 3.0, 1.8, COL_WHITE);
                }
            }

            let title_col = match status {
                StepStatus::Pending => COL_MUTED,
                _ => COL_INK,
            };
            draw_text(
                g,
                component.title(),
                RectLogical {
                    x: x + 26.0,
                    y: ry + 1.0,
                    w: inner_w * 0.54,
                    h: 20.0,
                },
                13.0,
                matches!(status, StepStatus::Active(_) | StepStatus::Verifying),
                title_col,
                StringAlignmentNear,
                true,
                false,
            );

            let (detail, detail_col) = match status {
                StepStatus::Pending => ("Pending".to_owned(), COL_MUTED),
                StepStatus::Active(s) => (s.clone(), COL_QUIET),
                StepStatus::Verifying => ("Verifying SHA-256".to_owned(), COL_QUIET),
                StepStatus::Done(s) => (s.clone(), COL_GREEN),
                StepStatus::Skipped(s) => (s.clone(), COL_QUIET),
                StepStatus::Failed(s) => (s.clone(), COL_RED),
            };
            draw_text(
                g,
                &detail,
                RectLogical {
                    x: x + inner_w * 0.56,
                    y: ry + 2.0,
                    w: inner_w * 0.44,
                    h: 20.0,
                },
                12.0,
                false,
                detail_col,
                StringAlignmentFar,
                true,
                false,
            );
        }
    }
}

unsafe fn paint_done_card(g: *mut GpGraphics, outcome: &InstallOutcome, card: RectLogical) {
    unsafe {
        let pad = 22.0;
        let x = card.x + pad;
        let inner_w = card.w - pad * 2.0;

        // Crisp emerald checkmark badge.
        fill_circle(g, x + 16.0, card.y + 34.0, 16.0, COL_GREEN);
        draw_checkmark(g, x + 16.0, card.y + 34.0, 7.0, 2.6, COL_PAGE);

        draw_text(
            g,
            "hexu is installed",
            RectLogical {
                x: x + 44.0,
                y: card.y + 18.0,
                w: inner_w - 44.0,
                h: 24.0,
            },
            17.0,
            true,
            COL_INK,
            StringAlignmentNear,
            false,
            false,
        );
        draw_text(
            g,
            &format!("Installed into {}", outcome.prefix.display()),
            RectLogical {
                x: x + 44.0,
                y: card.y + 42.0,
                w: inner_w - 44.0,
                h: 20.0,
            },
            12.0,
            false,
            COL_QUIET,
            StringAlignmentNear,
            true,
            true,
        );

        draw_line(g, x, card.y + 76.0, x + inner_w, card.y + 76.0, 1.0, COL_LINE);

        let mut rows: Vec<(&str, String)> = vec![("hexu CLI", outcome.hexu_tag.clone())];
        if let Some(tag) = &outcome.ui_tag {
            rows.push(("hexu-ui", tag.clone()));
        }
        if let Some(tag) = &outcome.daemon_tag {
            rows.push(("hexud", tag.clone()));
        }
        rows.push((
            "User PATH",
            if outcome.path_updated {
                "Added (open a new terminal to use hexu)".into()
            } else {
                "Already configured".into()
            },
        ));
        if outcome.shortcut_path.is_some() {
            rows.push(("Start Menu", "Shortcut created".into()));
        }

        let max_rows = if outcome.warnings.is_empty() { 5 } else { 4 };
        for (i, (k, v)) in rows.iter().take(max_rows).enumerate() {
            let ry = card.y + 88.0 + (i as f32) * 24.0;
            draw_text(
                g,
                k,
                RectLogical {
                    x,
                    y: ry,
                    w: 100.0,
                    h: 20.0,
                },
                12.5,
                true,
                COL_QUIET,
                StringAlignmentNear,
                false,
                false,
            );
            draw_text(
                g,
                v,
                RectLogical {
                    x: x + 104.0,
                    y: ry,
                    w: inner_w - 104.0,
                    h: 20.0,
                },
                12.5,
                false,
                COL_INK,
                StringAlignmentNear,
                true,
                false,
            );
        }

        if let Some(warn) = outcome.warnings.first() {
            draw_text(
                g,
                warn,
                RectLogical {
                    x,
                    y: card.y + 220.0,
                    w: inner_w,
                    h: 34.0,
                },
                11.5,
                false,
                COL_QUIET,
                StringAlignmentNear,
                false,
                false,
            );
        }
    }
}

unsafe fn paint_error_card(
    g: *mut GpGraphics,
    message: &str,
    hint: Option<&str>,
    card: RectLogical,
) {
    unsafe {
        let pad = 22.0;
        let x = card.x + pad;
        let inner_w = card.w - pad * 2.0;

        fill_circle(g, x + 16.0, card.y + 34.0, 16.0, COL_RED);
        draw_cross(g, x + 16.0, card.y + 34.0, 6.0, 2.5, COL_WHITE);

        draw_text(
            g,
            "Installation did not complete",
            RectLogical {
                x: x + 44.0,
                y: card.y + 22.0,
                w: inner_w - 44.0,
                h: 24.0,
            },
            16.5,
            true,
            COL_INK,
            StringAlignmentNear,
            false,
            false,
        );

        let box_rect = RectLogical {
            x,
            y: card.y + 68.0,
            w: inner_w,
            h: 130.0,
        };
        fill_rounded_rect(g, box_rect, 10.0, COL_GROUND);
        stroke_rounded_rect(g, box_rect, 10.0, 1.0, COL_LINE);

        draw_text(
            g,
            message,
            RectLogical {
                x: box_rect.x + 12.0,
                y: box_rect.y + 12.0,
                w: box_rect.w - 24.0,
                h: box_rect.h - 24.0,
            },
            12.5,
            false,
            COL_INK,
            StringAlignmentNear,
            false,
            false,
        );

        if let Some(hint) = hint {
            draw_text(
                g,
                hint,
                RectLogical {
                    x,
                    y: card.y + 210.0,
                    w: inner_w,
                    h: 40.0,
                },
                12.5,
                false,
                COL_QUIET,
                StringAlignmentNear,
                false,
                false,
            );
        }
    }
}

unsafe fn draw_button(
    g: *mut GpGraphics,
    btn: &Button,
    hovered: bool,
    pressed: bool,
    focused: bool,
) {
    unsafe {
        let radius = match btn.style {
            ButtonStyle::Compact => 8.0,
            ButtonStyle::PrimaryAmber | ButtonStyle::Secondary => btn.rect.h * 0.5,
        };

        let (bg, border, fg, bold) = match btn.style {
            ButtonStyle::PrimaryAmber => {
                let bg = if pressed {
                    0xFFD9_7706
                } else if hovered {
                    COL_AMBER_HOVER
                } else {
                    COL_AMBER
                };
                (bg, None, COL_AMBER_INK, true)
            }
            ButtonStyle::Secondary | ButtonStyle::Compact => {
                let bg = if pressed {
                    COL_GROUND
                } else if hovered {
                    COL_RAISED_HOVER
                } else {
                    COL_RAISED
                };
                (bg, Some(COL_LINE), COL_INK, false)
            }
        };

        fill_rounded_rect(g, btn.rect, radius, bg);
        if let Some(border_col) = border {
            stroke_rounded_rect(g, btn.rect, radius, 1.0, border_col);
        }
        if focused {
            let ring = RectLogical {
                x: btn.rect.x - 2.5,
                y: btn.rect.y - 2.5,
                w: btn.rect.w + 5.0,
                h: btn.rect.h + 5.0,
            };
            stroke_rounded_rect(g, ring, radius + 2.5, 1.6, COL_FOCUS_RING);
        }

        let font_size = match btn.style {
            ButtonStyle::Compact => 12.0,
            _ => 13.5,
        };
        draw_text_centered(g, &btn.label, btn.rect, font_size, bold, fg);
    }
}

/// Paints the exact hexu vector lockup (rounded hexagon + lowercase `h` + amber cursor +
/// Archivo wordmark `hexu`) matching `brand/logo/lockup-on-dark.svg`.
unsafe fn draw_hexu_lockup(g: *mut GpGraphics, x: f32, y: f32, height: f32) {
    unsafe {
        let mut saved: u32 = 0;
        GdipSaveGraphics(g, &mut saved);

        // Mark viewBox is 563x563 starting at (230.5, 230.5).
        let mark_scale = height / 563.0;
        GdipTranslateWorldTransform(g, x, y, MatrixOrderPrepend);
        GdipScaleWorldTransform(g, mark_scale, mark_scale, MatrixOrderPrepend);
        GdipTranslateWorldTransform(g, -230.5, -230.5, MatrixOrderPrepend);

        // 1. White rounded hexagon (`#ffffff`), exact 6 corner arcs of radius 48 in 1024-space.
        let mut hex_path: *mut GpPath = ptr::null_mut();
        if GdipCreatePath(FillModeWinding, &mut hex_path) == 0 && !hex_path.is_null() {
            let r = 48.0;
            let d = r * 2.0;
            let corners: [(f32, f32, f32); 6] = [
                (512.0, 278.92, 240.0),
                (714.0, 395.55, 300.0),
                (714.0, 628.45, 0.0),
                (512.0, 745.08, 60.0),
                (310.0, 628.45, 120.0),
                (310.0, 395.55, 180.0),
            ];
            GdipStartPathFigure(hex_path);
            for (cx, cy, start) in corners {
                GdipAddPathArc(hex_path, cx - r, cy - r, d, d, start, 60.0);
            }
            GdipClosePathFigure(hex_path);
            fill_path(g, hex_path, COL_WHITE);
            GdipDeletePath(hex_path);
        }

        // 2. Dark lowercase `h` (`#141518`) matching `bare-on-dark.svg`.
        let mut h_path: *mut GpPath = ptr::null_mut();
        if GdipCreatePath(FillModeWinding, &mut h_path) == 0 && !h_path.is_null() {
            GdipStartPathFigure(h_path);
            GdipAddPathLine(h_path, 380.0, 375.0, 434.0, 375.0);
            GdipAddPathLine(h_path, 434.0, 375.0, 434.0, 470.5);
            GdipAddPathBezier(h_path, 434.0, 470.5, 446.0, 455.0, 464.0, 446.5, 486.5, 446.5);
            GdipAddPathBezier(h_path, 486.5, 446.5, 533.0, 446.5, 559.0, 477.0, 559.0, 523.0);
            GdipAddPathLine(h_path, 559.0, 523.0, 559.0, 649.0);
            GdipAddPathLine(h_path, 559.0, 649.0, 505.5, 649.0);
            GdipAddPathLine(h_path, 505.5, 649.0, 505.5, 535.0);
            GdipAddPathBezier(h_path, 505.5, 535.0, 505.5, 510.0, 492.5, 497.0, 469.5, 497.0);
            GdipAddPathBezier(h_path, 469.5, 497.0, 447.0, 497.0, 434.0, 511.5, 434.0, 537.0);
            GdipAddPathLine(h_path, 434.0, 537.0, 434.0, 649.0);
            GdipAddPathLine(h_path, 434.0, 649.0, 380.0, 649.0);
            GdipClosePathFigure(h_path);
            fill_path(g, h_path, COL_LOGO_INK);
            GdipDeletePath(h_path);
        }

        // 3. Amber cursor (`#f59e0b`).
        fill_rect(g, 590.5, 603.5, 87.0, 45.0, COL_AMBER);

        GdipRestoreGraphics(g, saved);

        // 4. Exact Archivo wordmark `hexu` from `brand/logo/lockup-on-dark.svg`.
        let mut saved_word: u32 = 0;
        GdipSaveGraphics(g, &mut saved_word);
        let lockup_scale = height / 280.0;
        GdipTranslateWorldTransform(
            g,
            x + 337.51 * lockup_scale,
            y + 217.77 * lockup_scale,
            MatrixOrderPrepend,
        );
        let word_scale = 0.215 * lockup_scale;
        GdipScaleWorldTransform(g, word_scale, word_scale, MatrixOrderPrepend);
        draw_hexu_wordmark(g, COL_WHITE);
        GdipRestoreGraphics(g, saved_word);
    }
}

unsafe fn add_quad(path: *mut GpPath, cur: &mut (f32, f32), qx: f32, qy: f32, ex: f32, ey: f32) {
    let (x0, y0) = *cur;
    let c1x = x0 + (2.0 / 3.0) * (qx - x0);
    let c1y = y0 + (2.0 / 3.0) * (qy - y0);
    let c2x = ex + (2.0 / 3.0) * (qx - ex);
    let c2y = ey + (2.0 / 3.0) * (qy - ey);
    unsafe {
        GdipAddPathBezier(path, x0, y0, c1x, c1y, c2x, c2y, ex, ey);
    }
    *cur = (ex, ey);
}

unsafe fn add_line(path: *mut GpPath, cur: &mut (f32, f32), x: f32, y: f32) {
    unsafe {
        GdipAddPathLine(path, cur.0, cur.1, x, y);
    }
    *cur = (x, y);
}

/// Renders the exact `hexu` Archivo 600 110% wordmark outlines from `lockup-on-dark.svg`.
unsafe fn draw_hexu_wordmark(g: *mut GpGraphics, color: u32) {
    unsafe {
        let mut path: *mut GpPath = ptr::null_mut();
        if GdipCreatePath(FillModeAlternate, &mut path) != 0 || path.is_null() {
            return;
        }

        // 'h'
        GdipStartPathFigure(path);
        let mut c = (67.4, 0.0);
        add_line(path, &mut c, 67.4, -723.4);
        add_line(path, &mut c, 195.8, -723.4);
        add_line(path, &mut c, 195.8, -461.2);
        add_line(path, &mut c, 202.8, -461.2);
        add_quad(path, &mut c, 224.2, -487.0, 252.0, -504.0);
        add_quad(path, &mut c, 279.8, -521.0, 312.7, -529.7);
        add_quad(path, &mut c, 345.6, -538.4, 381.6, -538.4);
        add_quad(path, &mut c, 441.2, -538.4, 484.1, -518.4);
        add_quad(path, &mut c, 527.0, -498.4, 550.2, -455.6);
        add_quad(path, &mut c, 573.4, -412.8, 573.4, -343.4);
        add_line(path, &mut c, 573.4, 0.0);
        add_line(path, &mut c, 444.4, 0.0);
        add_line(path, &mut c, 444.4, -320.6);
        add_quad(path, &mut c, 444.4, -351.0, 436.7, -371.5);
        add_quad(path, &mut c, 429.0, -392.0, 414.5, -404.5);
        add_quad(path, &mut c, 400.0, -417.0, 379.4, -422.4);
        add_quad(path, &mut c, 358.8, -427.8, 333.6, -427.8);
        add_quad(path, &mut c, 296.2, -427.8, 264.9, -411.0);
        add_quad(path, &mut c, 233.6, -394.2, 214.7, -364.6);
        add_quad(path, &mut c, 195.8, -335.0, 195.8, -295.6);
        add_line(path, &mut c, 195.8, 0.0);
        GdipClosePathFigure(path);

        // 'e' outer
        GdipStartPathFigure(path);
        c = (963.2, 12.0);
        add_quad(path, &mut c, 872.0, 12.0, 809.0, -17.5);
        add_quad(path, &mut c, 746.0, -47.0, 713.2, -108.0);
        add_quad(path, &mut c, 680.4, -169.0, 680.4, -263.0);
        add_quad(path, &mut c, 680.4, -356.8, 712.8, -417.7);
        add_quad(path, &mut c, 745.2, -478.6, 808.0, -508.5);
        add_quad(path, &mut c, 870.8, -538.4, 961.2, -538.4);
        add_quad(path, &mut c, 1048.8, -538.4, 1108.3, -509.1);
        add_quad(path, &mut c, 1167.8, -479.8, 1197.8, -421.0);
        add_quad(path, &mut c, 1227.8, -362.2, 1227.8, -272.2);
        add_line(path, &mut c, 1227.8, -231.4);
        add_line(path, &mut c, 813.4, -231.4);
        add_quad(path, &mut c, 815.8, -182.4, 833.0, -150.5);
        add_quad(path, &mut c, 850.2, -118.6, 883.3, -103.5);
        add_quad(path, &mut c, 916.4, -88.4, 965.4, -88.4);
        add_quad(path, &mut c, 988.0, -88.4, 1011.0, -94.0);
        add_quad(path, &mut c, 1034.0, -99.6, 1053.2, -111.1);
        add_quad(path, &mut c, 1072.4, -122.6, 1084.7, -140.6);
        add_quad(path, &mut c, 1097.0, -158.6, 1098.2, -183.2);
        add_line(path, &mut c, 1226.2, -183.2);
        add_quad(path, &mut c, 1226.2, -137.2, 1207.5, -100.8);
        add_quad(path, &mut c, 1188.8, -64.4, 1153.9, -39.4);
        add_quad(path, &mut c, 1119.0, -14.4, 1070.6, -1.2);
        add_quad(path, &mut c, 1022.2, 12.0, 963.2, 12.0);
        GdipClosePathFigure(path);

        // 'e' counter
        GdipStartPathFigure(path);
        c = (814.6, -319.8);
        add_line(path, &mut c, 1093.2, -319.8);
        add_quad(path, &mut c, 1093.2, -351.2, 1083.3, -373.4);
        add_quad(path, &mut c, 1073.4, -395.6, 1055.7, -410.0);
        add_quad(path, &mut c, 1038.0, -424.4, 1014.2, -430.9);
        add_quad(path, &mut c, 990.4, -437.4, 962.0, -437.4);
        add_quad(path, &mut c, 918.2, -437.4, 886.5, -424.6);
        add_quad(path, &mut c, 854.8, -411.8, 837.2, -385.6);
        add_quad(path, &mut c, 819.6, -359.4, 814.6, -319.8);
        GdipClosePathFigure(path);

        // 'x'
        GdipStartPathFigure(path);
        c = (1281.8, 0.0);
        add_line(path, &mut c, 1494.6, -272.2);
        add_line(path, &mut c, 1295.6, -526.4);
        add_line(path, &mut c, 1454.8, -526.4);
        add_line(path, &mut c, 1579.2, -361.8);
        add_line(path, &mut c, 1585.6, -361.8);
        add_line(path, &mut c, 1710.4, -526.4);
        add_line(path, &mut c, 1859.8, -526.4);
        add_line(path, &mut c, 1660.2, -273.2);
        add_line(path, &mut c, 1871.4, 0.0);
        add_line(path, &mut c, 1713.8, 0.0);
        add_line(path, &mut c, 1576.0, -183.6);
        add_line(path, &mut c, 1569.6, -183.6);
        add_line(path, &mut c, 1431.6, 0.0);
        GdipClosePathFigure(path);

        // 'u'
        GdipStartPathFigure(path);
        c = (2127.2, 12.0);
        add_quad(path, &mut c, 2037.6, 12.0, 1986.5, -33.7);
        add_quad(path, &mut c, 1935.4, -79.4, 1935.4, -183.0);
        add_line(path, &mut c, 1935.4, -526.4);
        add_line(path, &mut c, 2063.8, -526.4);
        add_line(path, &mut c, 2063.8, -205.8);
        add_quad(path, &mut c, 2063.8, -175.4, 2071.5, -154.9);
        add_quad(path, &mut c, 2079.2, -134.4, 2093.7, -121.9);
        add_quad(path, &mut c, 2108.2, -109.4, 2128.8, -104.0);
        add_quad(path, &mut c, 2149.4, -98.6, 2174.6, -98.6);
        add_quad(path, &mut c, 2212.0, -98.6, 2243.3, -115.4);
        add_quad(path, &mut c, 2274.6, -132.2, 2293.5, -162.1);
        add_quad(path, &mut c, 2312.4, -192.0, 2312.4, -230.8);
        add_line(path, &mut c, 2312.4, -526.4);
        add_line(path, &mut c, 2440.8, -526.4);
        add_line(path, &mut c, 2440.8, 0.0);
        add_line(path, &mut c, 2335.8, 0.0);
        add_line(path, &mut c, 2325.8, -78.0);
        add_line(path, &mut c, 2318.0, -78.0);
        add_quad(path, &mut c, 2296.0, -48.0, 2266.3, -28.1);
        add_quad(path, &mut c, 2236.6, -8.2, 2201.3, 1.9);
        add_quad(path, &mut c, 2166.0, 12.0, 2127.2, 12.0);
        GdipClosePathFigure(path);

        fill_path(g, path, color);
        GdipDeletePath(path);
    }
}

unsafe fn make_rounded_rect_path(r: RectLogical, radius: f32) -> *mut GpPath {
    unsafe {
        let mut path: *mut GpPath = ptr::null_mut();
        if GdipCreatePath(FillModeWinding, &mut path) != 0 || path.is_null() {
            return ptr::null_mut();
        }
        let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.5);
        let d = rad * 2.0;
        GdipStartPathFigure(path);
        GdipAddPathArc(path, r.x, r.y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, r.x + r.w - d, r.y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, r.x + r.w - d, r.y + r.h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, r.x, r.y + r.h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
        path
    }
}

unsafe fn fill_path(g: *mut GpGraphics, path: *mut GpPath, color: u32) {
    unsafe {
        let mut brush: *mut GpBrush = ptr::null_mut();
        if GdipCreateSolidFill(color, (&mut brush as *mut *mut GpBrush).cast()) == 0
            && !brush.is_null()
        {
            GdipFillPath(g, brush, path);
            GdipDeleteBrush(brush);
        }
    }
}

unsafe fn fill_rect(g: *mut GpGraphics, x: f32, y: f32, w: f32, h: f32, color: u32) {
    unsafe {
        let mut brush: *mut GpBrush = ptr::null_mut();
        if GdipCreateSolidFill(color, (&mut brush as *mut *mut GpBrush).cast()) == 0
            && !brush.is_null()
        {
            GdipFillRectangle(g, brush, x, y, w, h);
            GdipDeleteBrush(brush);
        }
    }
}

unsafe fn fill_rounded_rect(g: *mut GpGraphics, rect: RectLogical, radius: f32, color: u32) {
    unsafe {
        let path = make_rounded_rect_path(rect, radius);
        if !path.is_null() {
            fill_path(g, path, color);
            GdipDeletePath(path);
        }
    }
}

unsafe fn stroke_rounded_rect(
    g: *mut GpGraphics,
    rect: RectLogical,
    radius: f32,
    width: f32,
    color: u32,
) {
    unsafe {
        let path = make_rounded_rect_path(rect, radius);
        if !path.is_null() {
            let mut pen: *mut GpPen = ptr::null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
                GdipDrawPath(g, pen, path);
                GdipDeletePen(pen);
            }
            GdipDeletePath(path);
        }
    }
}

unsafe fn draw_line(
    g: *mut GpGraphics,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    width: f32,
    color: u32,
) {
    unsafe {
        let mut pen: *mut GpPen = ptr::null_mut();
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
            GdipDrawLine(g, pen, x1, y1, x2, y2);
            GdipDeletePen(pen);
        }
    }
}

unsafe fn fill_circle(g: *mut GpGraphics, cx: f32, cy: f32, r: f32, color: u32) {
    unsafe {
        let mut brush: *mut GpBrush = ptr::null_mut();
        if GdipCreateSolidFill(color, (&mut brush as *mut *mut GpBrush).cast()) == 0
            && !brush.is_null()
        {
            GdipFillEllipse(g, brush, cx - r, cy - r, r * 2.0, r * 2.0);
            GdipDeleteBrush(brush);
        }
    }
}

unsafe fn stroke_circle(g: *mut GpGraphics, cx: f32, cy: f32, r: f32, width: f32, color: u32) {
    unsafe {
        let mut pen: *mut GpPen = ptr::null_mut();
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
            GdipDrawEllipse(g, pen, cx - r, cy - r, r * 2.0, r * 2.0);
            GdipDeletePen(pen);
        }
    }
}

unsafe fn draw_spinner_arc(
    g: *mut GpGraphics,
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    sweep_deg: f32,
    width: f32,
    color: u32,
) {
    unsafe {
        let mut pen: *mut GpPen = ptr::null_mut();
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
            GdipDrawArc(
                g,
                pen,
                cx - r,
                cy - r,
                r * 2.0,
                r * 2.0,
                start_deg,
                sweep_deg,
            );
            GdipDeletePen(pen);
        }
    }
}

unsafe fn draw_checkmark(g: *mut GpGraphics, cx: f32, cy: f32, size: f32, width: f32, color: u32) {
    unsafe {
        let mut pen: *mut GpPen = ptr::null_mut();
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
            let x0 = cx - size * 0.9;
            let y0 = cy + size * 0.05;
            let x1 = cx - size * 0.2;
            let y1 = cy + size * 0.75;
            let x2 = cx + size * 0.95;
            let y2 = cy - size * 0.65;
            GdipDrawLine(g, pen, x0, y0, x1, y1);
            GdipDrawLine(g, pen, x1, y1, x2, y2);
            GdipDeletePen(pen);
        }
    }
}

unsafe fn draw_cross(g: *mut GpGraphics, cx: f32, cy: f32, size: f32, width: f32, color: u32) {
    unsafe {
        let mut pen: *mut GpPen = ptr::null_mut();
        if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
            GdipDrawLine(g, pen, cx - size, cy - size, cx + size, cy + size);
            GdipDrawLine(g, pen, cx + size, cy - size, cx - size, cy + size);
            GdipDeletePen(pen);
        }
    }
}

unsafe fn create_ui_font_family() -> *mut GpFontFamily {
    unsafe {
        for name in ["Segoe UI Variable Text", "Segoe UI", "Arial"] {
            let w = wide(name);
            let mut family: *mut GpFontFamily = ptr::null_mut();
            if GdipCreateFontFamilyFromName(w.as_ptr(), ptr::null_mut(), &mut family) == 0
                && !family.is_null()
            {
                return family;
            }
        }
        ptr::null_mut()
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text(
    g: *mut GpGraphics,
    text: &str,
    rect: RectLogical,
    size_px: f32,
    bold: bool,
    color: u32,
    align: i32,
    single_line: bool,
    path_ellipsis: bool,
) {
    unsafe {
        let family = create_ui_font_family();
        if family.is_null() {
            return;
        }
        let mut font: *mut GpFont = ptr::null_mut();
        let style = if bold { FontStyleBold } else { FontStyleRegular };
        if GdipCreateFont(family, size_px, style, UnitPixel, &mut font) != 0 || font.is_null() {
            GdipDeleteFontFamily(family);
            return;
        }
        let mut fmt: *mut GpStringFormat = ptr::null_mut();
        let flags = if single_line {
            StringFormatFlagsNoWrap
        } else {
            0
        };
        if GdipCreateStringFormat(flags, 0, &mut fmt) == 0 && !fmt.is_null() {
            GdipSetStringFormatAlign(fmt, align);
            GdipSetStringFormatLineAlign(fmt, StringAlignmentNear);
            if single_line {
                GdipSetStringFormatTrimming(
                    fmt,
                    if path_ellipsis {
                        StringTrimmingEllipsisPath
                    } else {
                        StringTrimmingEllipsisCharacter
                    },
                );
            }
            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, (&mut brush as *mut *mut GpBrush).cast()) == 0
                && !brush.is_null()
            {
                let w: Vec<u16> = text.encode_utf16().collect();
                let layout = RectF {
                    X: rect.x,
                    Y: rect.y,
                    Width: rect.w,
                    Height: rect.h,
                };
                GdipDrawString(g, w.as_ptr(), w.len() as i32, font, &layout, fmt, brush);
                GdipDeleteBrush(brush);
            }
            GdipDeleteStringFormat(fmt);
        }
        GdipDeleteFont(font);
        GdipDeleteFontFamily(family);
    }
}

unsafe fn draw_text_centered(
    g: *mut GpGraphics,
    text: &str,
    rect: RectLogical,
    size_px: f32,
    bold: bool,
    color: u32,
) {
    unsafe {
        let family = create_ui_font_family();
        if family.is_null() {
            return;
        }
        let mut font: *mut GpFont = ptr::null_mut();
        let style = if bold { FontStyleBold } else { FontStyleRegular };
        if GdipCreateFont(family, size_px, style, UnitPixel, &mut font) != 0 || font.is_null() {
            GdipDeleteFontFamily(family);
            return;
        }
        let mut fmt: *mut GpStringFormat = ptr::null_mut();
        if GdipCreateStringFormat(StringFormatFlagsNoWrap, 0, &mut fmt) == 0 && !fmt.is_null() {
            GdipSetStringFormatAlign(fmt, StringAlignmentCenter);
            GdipSetStringFormatLineAlign(fmt, StringAlignmentCenter);
            let mut brush: *mut GpBrush = ptr::null_mut();
            if GdipCreateSolidFill(color, (&mut brush as *mut *mut GpBrush).cast()) == 0
                && !brush.is_null()
            {
                let w: Vec<u16> = text.encode_utf16().collect();
                let layout = RectF {
                    X: rect.x,
                    Y: rect.y,
                    Width: rect.w,
                    Height: rect.h,
                };
                GdipDrawString(g, w.as_ptr(), w.len() as i32, font, &layout, fmt, brush);
                GdipDeleteBrush(brush);
            }
            GdipDeleteStringFormat(fmt);
        }
        GdipDeleteFont(font);
        GdipDeleteFontFamily(family);
    }
}
