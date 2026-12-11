use std::sync::atomic::Ordering;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_F1, VK_LWIN,
    VK_MENU, VK_RWIN, VK_SHIFT,
};

use crate::core::AppState;
use crate::features::scan::state::ScanControl;
use crate::features::window::CancelSignal;

pub const STOP_HOTKEY_ID: i32 = 1;

pub fn register_hotkey(state: &AppState) {
    if state.scan.borrow().hotkey_registered {
        return;
    }
    let hwnd = state.main_window.borrow().hwnd;
    let stop_key = state.settings.borrow().values.stop_key;
    let vk = (VK_F1.0 as u32) + (stop_key - 1) as u32;
    let registered =
        unsafe { RegisterHotKey(Some(hwnd), STOP_HOTKEY_ID, MOD_NOREPEAT, vk) }.is_ok();
    let mut scan = state.scan.borrow_mut();
    scan.hotkey_registered = registered;
    scan.hotkey_available = registered;
}

pub fn release_hotkey(state: &AppState) {
    if !state.scan.borrow().hotkey_registered {
        return;
    }
    let hwnd = state.main_window.borrow().hwnd;
    let _ = unsafe { UnregisterHotKey(Some(hwnd), STOP_HOTKEY_ID) };
    state.scan.borrow_mut().hotkey_registered = false;
}

pub fn check_hotkey(state: &AppState) {
    if state.scan.borrow().worker.is_some() {
        return;
    }
    register_hotkey(state);
    release_hotkey(state);
}

pub fn wake_capture(ctrl: &ScanControl) {
    let event = ctrl.frame_ready.lock().unwrap().clone();
    if let Some(event) = event {
        event.signal();
    }
}

pub fn request_stop(ctrl: &ScanControl) {
    ctrl.stop.store(true, Ordering::Release);
    wake_capture(ctrl);
}

pub fn request_stop_state(state: &AppState) {
    if let Ok(scan) = state.scan.try_borrow() {
        let ctrl = scan.control.clone();
        drop(scan);
        request_stop(&ctrl);
    }
}

pub fn stop_requested(ctrl: &ScanControl) -> bool {
    if ctrl.hotkey_enabled.load(Ordering::Relaxed) {
        let stop_key = ctrl.stop_key.load(Ordering::Relaxed);
        let vk = (VK_F1.0 as i32) + stop_key - 1;
        if (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0 {
            let modifiers = unsafe {
                GetAsyncKeyState(VK_SHIFT.0 as i32)
                    | GetAsyncKeyState(VK_CONTROL.0 as i32)
                    | GetAsyncKeyState(VK_MENU.0 as i32)
                    | GetAsyncKeyState(VK_LWIN.0 as i32)
                    | GetAsyncKeyState(VK_RWIN.0 as i32)
            };
            if (modifiers as u16 & 0x8000) == 0 {
                ctrl.stop.store(true, Ordering::Release);
            }
        }
    }
    ctrl.stop.load(Ordering::Acquire)
}

impl CancelSignal for ScanControl {
    fn is_cancelled(&self) -> bool {
        stop_requested(self)
    }

    fn cancel(&self) {
        request_stop(self);
    }
}
