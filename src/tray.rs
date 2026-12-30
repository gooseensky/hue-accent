// The tray owns a dedicated Win32 message loop. Bridge I/O stays on the monitor thread.
use std::{
    ptr::{null, null_mut},
    sync::mpsc,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub fn error(text: &str) {
    let wide: Vec<_> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(null_mut(), wide.as_ptr(), w!("Hue Accent"), MB_ICONERROR);
    }
}
pub struct Icon(HWND);
fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of_val(&d) as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}
impl Icon {
    pub fn update(&self, text: &str) {
        let mut d = data(self.0);
        d.uFlags = NIF_TIP;
        for (dest, c) in d
            .szTip
            .iter_mut()
            .take(127)
            .zip(format!("Hue Accent | {text}").encode_utf16())
        {
            *dest = c
        }
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &data(self.0));
            PostMessageW(self.0, WM_CLOSE, 0, 0);
        }
    }
}
fn open() {
    if let Err(e) = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn())
    {
        error(&e.to_string())
    }
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_APP {
            match lp as u32 {
                WM_LBUTTONUP => open(),
                WM_RBUTTONUP => {
                    let menu = CreatePopupMenu();
                    if menu.is_null() {
                        return 0;
                    }
                    AppendMenuW(menu, MF_STRING, 1, w!("Open Hue Accent"));
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        2,
                        if std::path::Path::new("paused").exists() {
                            w!("Resume")
                        } else {
                            w!("Pause")
                        },
                    );
                    AppendMenuW(menu, MF_STRING, 3, w!("Quit until next sign-in"));
                    let mut p = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    SetForegroundWindow(hwnd);
                    let choice = TrackPopupMenu(
                        menu,
                        TPM_RETURNCMD | TPM_RIGHTBUTTON,
                        p.x,
                        p.y,
                        0,
                        hwnd,
                        null(),
                    );
                    DestroyMenu(menu);
                    match choice {
                        1 => open(),
                        2 => {
                            if let Err(e) = crate::app::toggle() {
                                error(&e.to_string())
                            }
                        }
                        3 => {
                            if let Err(e) = std::fs::write("quit", b"") {
                                error(&e.to_string())
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            return 0;
        }
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
fn tray_icon() -> HICON {
    let png = include_bytes!("../resources/tray.png");
    unsafe {
        CreateIconFromResourceEx(
            png.as_ptr(),
            png.len() as u32,
            TRUE,
            0x0003_0000,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
    }
}

#[test]
fn loads_tray_icon() {
    let icon = tray_icon();
    assert!(!icon.is_null());
    unsafe { DestroyIcon(icon) };
}

pub fn start() -> Option<Icon> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        let instance = GetModuleHandleW(null());
        let name = w!("HueAccentMonitor");
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: name,
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            0,
            name,
            name,
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut d = data(hwnd);
        d.uFlags = NIF_MESSAGE | NIF_ICON;
        d.uCallbackMessage = WM_APP;
        let icon = tray_icon();
        d.hIcon = if icon.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            icon
        };
        let added = Shell_NotifyIconW(NIM_ADD, &d);
        if !icon.is_null() {
            DestroyIcon(icon);
        }
        if added == 0 {
            return;
        }
        if tx.send(hwnd as usize).is_err() {
            Shell_NotifyIconW(NIM_DELETE, &d);
            return;
        }
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    rx.recv_timeout(Duration::from_secs(3))
        .ok()
        .map(|h| Icon(h as HWND))
}
