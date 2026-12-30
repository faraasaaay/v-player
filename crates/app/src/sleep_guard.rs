/// Keeps the Windows display and system awake using `SetThreadExecutionState`
/// and automatically releases the lock on drop.
pub struct SleepGuard {
    active: bool,
}

impl SleepGuard {
    pub fn new() -> Self {
        Self { active: false }
    }

    pub fn set_keep_awake(&mut self, keep_awake: bool) {
        if self.active == keep_awake {
            return;
        }
        self.active = keep_awake;
        apply_execution_state(keep_awake);
    }
}

impl Default for SleepGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        if self.active {
            apply_execution_state(false);
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_execution_state(keep_awake: bool) {
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    let flags = if keep_awake {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_execution_state(_keep_awake: bool) {}

/// Respects the Windows "Animation effects" accessibility setting.
#[cfg(target_os = "windows")]
pub fn system_animations_enabled() -> bool {
    use std::ffi::c_void;
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    let mut enabled: i32 = 1;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_err() || enabled != 0
}

#[cfg(not(target_os = "windows"))]
pub fn system_animations_enabled() -> bool {
    true
}
