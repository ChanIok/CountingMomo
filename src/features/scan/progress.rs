use std::ffi::c_void;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::features::scan::state::{ScanControl, WorkerContext};
use crate::ui::main_window;

pub fn post_scan_update(ctrl: &ScanControl) {
    let raw = ctrl.notify_hwnd.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        let _ = unsafe { PostMessageW(Some(hwnd), main_window::SCAN_UPDATE, WPARAM(0), LPARAM(0)) };
    }
}

pub fn publish_progress(ctx: &WorkerContext) {
    let notify = {
        let mut channel = ctx.control.channel.lock().unwrap();
        channel.latest = ctx.session.progress.clone();
        if !channel.notification_pending {
            channel.notification_pending = true;
            true
        } else {
            false
        }
    };
    if notify {
        post_scan_update(&ctx.control);
    }
}
