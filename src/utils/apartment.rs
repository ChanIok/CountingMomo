use std::marker::PhantomData;
use std::rc::Rc;

use windows::Win32::System::WinRT::{
    RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RO_INIT_TYPE, RoInitialize, RoUninitialize,
};
use windows::core::Result as WinResult;

/// Scoped WinRT/COM apartment guard for the current thread.
///
/// Declare before any COM/WinRT state (such as `AppState` or `WorkerContext`) so Rust's
/// reverse drop order releases every COM/WinRT interface before `RoUninitialize` tears down
/// the apartment. `!Send` and `!Sync` because `RoUninitialize` must run on the initializing
/// thread.
#[must_use = "dropping this guard immediately uninitializes the WinRT/COM apartment"]
pub struct Apartment {
    _not_send_sync: PhantomData<Rc<()>>,
}

impl Apartment {
    pub fn init_sta() -> WinResult<Self> {
        Self::init(RO_INIT_SINGLETHREADED)
    }

    pub fn init_mta() -> WinResult<Self> {
        Self::init(RO_INIT_MULTITHREADED)
    }

    fn init(kind: RO_INIT_TYPE) -> WinResult<Self> {
        // Both S_OK and S_FALSE return Ok(()) and increment the thread's apartment count;
        // RPC_E_CHANGED_MODE returns Err and must not be paired with RoUninitialize.
        unsafe { RoInitialize(kind) }?;
        Ok(Self {
            _not_send_sync: PhantomData,
        })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::UI::ViewManagement::UISettings;
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;

    #[test]
    fn sta_guard_releases_winrt_objects_before_ro_uninitialize() {
        let _apartment = Apartment::init_sta().expect("WinRT STA init");
        let _settings = UISettings::new().expect("UISettings::new");
    }

    #[test]
    fn mta_guard_balances_reentrant_init_and_rejects_mode_conflict() {
        let _outer = Apartment::init_mta().expect("outer WinRT MTA init");
        let _inner = Apartment::init_mta().expect("reentrant WinRT MTA init");
        let conflict = Apartment::init_sta()
            .err()
            .expect("STA init on MTA thread must fail");
        assert_eq!(conflict.code(), RPC_E_CHANGED_MODE);
    }
}
