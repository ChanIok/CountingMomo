use std::cell::Cell;
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::PCWSTR;

use crate::core::{Error, error, with_detail};

struct ReusableTimer {
    handle: Cell<Option<HANDLE>>,
}

impl ReusableTimer {
    const fn new() -> Self {
        Self {
            handle: Cell::new(None),
        }
    }

    fn acquire(&self) -> Result<HANDLE, Error> {
        if let Some(handle) = self.handle.get() {
            return Ok(handle);
        }
        let created = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .map_err(|_| {
            let code = unsafe { GetLastError().0 };
            with_detail(
                error("error.timer.failed"),
                format!("CreateWaitableTimerExW Win32={code}"),
            )
        })?;
        self.handle.set(Some(created));
        Ok(created)
    }
}

impl Drop for ReusableTimer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.get() {
            let _ = unsafe { CloseHandle(handle) };
        }
    }
}

thread_local! {
    static REUSABLE: ReusableTimer = const { ReusableTimer::new() };
}

pub fn sleep_until(deadline: Instant) -> Result<(), Error> {
    let now = Instant::now();
    if deadline <= now {
        return Ok(());
    }
    let remaining = deadline - now;
    let hundred_ns = (remaining.as_nanos() / 100) as i64;
    if hundred_ns <= 0 {
        return Ok(());
    }

    let handle = REUSABLE.with(|timer| timer.acquire())?;
    let due = -hundred_ns;
    if unsafe { SetWaitableTimer(handle, &due, 0, None, None, false) }.is_err() {
        let code = unsafe { GetLastError().0 };
        return Err(with_detail(
            error("error.timer.failed"),
            format!("SetWaitableTimer Win32={code}"),
        ));
    }

    let waited = unsafe { WaitForSingleObject(handle, INFINITE) };
    if waited != WAIT_OBJECT_0 {
        let code = unsafe { GetLastError().0 };
        return Err(with_detail(
            error("error.timer.failed"),
            format!("WaitForSingleObject result={} Win32={code}", waited.0),
        ));
    }
    Ok(())
}
