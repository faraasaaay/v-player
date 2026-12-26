#![allow(dead_code, non_camel_case_types)]

use std::ffi::{CStr, c_char, c_double, c_int, c_void};
use std::path::{Path, PathBuf};

use libloading::Library;

use crate::PlayerError;

pub enum mpv_handle {}
pub enum mpv_render_context {}

// mpv_format
pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_OSD_STRING: c_int = 2;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

// mpv_event_id
pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

// mpv_end_file_reason
pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;
pub const MPV_END_FILE_REASON_REDIRECT: c_int = 5;

// mpv_render_param_type
pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_ADVANCED_CONTROL: c_int = 10;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub const MPV_RENDER_PARAM_SW_SIZE: c_int = 17;
pub const MPV_RENDER_PARAM_SW_FORMAT: c_int = 18;
pub const MPV_RENDER_PARAM_SW_STRIDE: c_int = 19;
pub const MPV_RENDER_PARAM_SW_POINTER: c_int = 20;
pub const MPV_RENDER_PARAM_D3D11_INIT_PARAMS: c_int = 21;
pub const MPV_RENDER_PARAM_D3D11_FBO: c_int = 22;
pub const MPV_RENDER_PARAM_RENDERER: c_int = 23;

// mpv_render_update_flag
pub const MPV_RENDER_UPDATE_FRAME: u64 = 1;

// API type C strings (null-terminated)
pub const MPV_RENDER_API_TYPE_D3D11: &[u8] = b"d3d11\0";
pub const MPV_RENDER_API_TYPE_SW: &[u8] = b"sw\0";
pub const MPV_RENDER_RENDERER_GPU_NEXT: &[u8] = b"gpu-next\0";
pub const MPV_SW_FORMAT_BGR0: &[u8] = b"bgr0\0";

// mpv_error
pub const MPV_ERROR_NOT_IMPLEMENTED: c_int = -19;

#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
pub struct mpv_event_log_message {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

#[repr(C)]
pub struct mpv_render_param {
    pub param_type: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_d3d11_init_params {
    pub device: *mut c_void,
}

#[repr(C)]
pub struct mpv_d3d11_fbo {
    pub tex: *mut c_void,
}

pub type RenderUpdateFn = unsafe extern "C" fn(cb_ctx: *mut c_void);

/// Dynamically loaded libmpv function table. Keeping the `Library` alive inside
/// this struct guarantees all function pointers stay valid until dropped.
pub struct MpvApi {
    _lib: Library,
    pub loaded_from: PathBuf,

    pub client_api_version: unsafe extern "C" fn() -> u64,
    pub error_string: unsafe extern "C" fn(error: c_int) -> *const c_char,
    pub free: unsafe extern "C" fn(data: *mut c_void),

    pub create: unsafe extern "C" fn() -> *mut mpv_handle,
    pub initialize: unsafe extern "C" fn(ctx: *mut mpv_handle) -> c_int,
    pub terminate_destroy: unsafe extern "C" fn(ctx: *mut mpv_handle),

    pub set_option_string: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        data: *const c_char,
    ) -> c_int,
    pub command_async: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        reply_userdata: u64,
        args: *const *const c_char,
    ) -> c_int,
    pub set_property: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        format: c_int,
        data: *mut c_void,
    ) -> c_int,
    pub set_property_string: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        data: *const c_char,
    ) -> c_int,
    pub get_property: unsafe extern "C" fn(
        ctx: *mut mpv_handle,
        name: *const c_char,
        format: c_int,
        data: *mut c_void,
    ) -> c_int,
    pub observe_property: unsafe extern "C" fn(
        mpv: *mut mpv_handle,
        reply_userdata: u64,
        name: *const c_char,
        format: c_int,
    ) -> c_int,
    pub request_log_messages:
        unsafe extern "C" fn(ctx: *mut mpv_handle, min_level: *const c_char) -> c_int,
    pub wait_event: unsafe extern "C" fn(ctx: *mut mpv_handle, timeout: c_double) -> *mut mpv_event,
    pub wakeup: unsafe extern "C" fn(ctx: *mut mpv_handle),

    pub render_context_create: unsafe extern "C" fn(
        res: *mut *mut mpv_render_context,
        mpv: *mut mpv_handle,
        params: *mut mpv_render_param,
    ) -> c_int,
    pub render_context_set_update_callback: unsafe extern "C" fn(
        ctx: *mut mpv_render_context,
        callback: Option<RenderUpdateFn>,
        callback_ctx: *mut c_void,
    ),
    pub render_context_update: unsafe extern "C" fn(ctx: *mut mpv_render_context) -> u64,
    pub render_context_render:
        unsafe extern "C" fn(ctx: *mut mpv_render_context, params: *mut mpv_render_param) -> c_int,
    pub render_context_free: unsafe extern "C" fn(ctx: *mut mpv_render_context),
}

// libmpv's exported functions are thread-safe (subject to the render API rules).
unsafe impl Send for MpvApi {}
unsafe impl Sync for MpvApi {}

impl MpvApi {
    /// Loads `libmpv-2.dll` (or platform equivalent) from the standard search
    /// locations: next to the executable, `vendor/mpv/`, or OS DLL search path.
    pub fn load() -> Result<Self, PlayerError> {
        let mut candidates = Vec::new();
        let dll_name = if cfg!(target_os = "windows") {
            "libmpv-2.dll"
        } else {
            "libmpv.so.2"
        };

        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join(dll_name));
        }
        candidates.push(PathBuf::from("vendor").join("mpv").join(dll_name));
        candidates.push(PathBuf::from(dll_name));

        let mut last_err = String::new();
        for path in candidates {
            match Self::load_from(&path) {
                Ok(api) => {
                    tracing::info!(path = %path.display(), "loaded libmpv");
                    return Ok(api);
                }
                Err(err) => {
                    last_err = format!("{}: {err}", path.display());
                }
            }
        }

        Err(PlayerError::LibraryNotFound {
            detail: format!(
                "Place libmpv-2.dll next to v-player.exe or run scripts/fetch-libmpv.ps1. Last error: {last_err}"
            ),
        })
    }

    /// Loads libmpv from an explicit path.
    pub fn load_from(path: &Path) -> Result<Self, String> {
        // SAFETY: loading a user-provided/bundled dynamic library at runtime.
        let lib = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;

        macro_rules! sym {
            ($name:literal) => {
                unsafe {
                    *lib.get($name).map_err(|e| {
                        format!(
                            "missing symbol {}: {e}",
                            std::str::from_utf8($name).unwrap_or("?")
                        )
                    })?
                }
            };
        }

        Ok(Self {
            client_api_version: sym!(b"mpv_client_api_version\0"),
            error_string: sym!(b"mpv_error_string\0"),
            free: sym!(b"mpv_free\0"),
            create: sym!(b"mpv_create\0"),
            initialize: sym!(b"mpv_initialize\0"),
            terminate_destroy: sym!(b"mpv_terminate_destroy\0"),
            set_option_string: sym!(b"mpv_set_option_string\0"),
            command_async: sym!(b"mpv_command_async\0"),
            set_property: sym!(b"mpv_set_property\0"),
            set_property_string: sym!(b"mpv_set_property_string\0"),
            get_property: sym!(b"mpv_get_property\0"),
            observe_property: sym!(b"mpv_observe_property\0"),
            request_log_messages: sym!(b"mpv_request_log_messages\0"),
            wait_event: sym!(b"mpv_wait_event\0"),
            wakeup: sym!(b"mpv_wakeup\0"),
            render_context_create: sym!(b"mpv_render_context_create\0"),
            render_context_set_update_callback: sym!(b"mpv_render_context_set_update_callback\0"),
            render_context_update: sym!(b"mpv_render_context_update\0"),
            render_context_render: sym!(b"mpv_render_context_render\0"),
            render_context_free: sym!(b"mpv_render_context_free\0"),
            loaded_from: path.to_path_buf(),
            _lib: lib,
        })
    }

    pub fn format_error(&self, code: c_int) -> String {
        let ptr = unsafe { (self.error_string)(code) };
        if ptr.is_null() {
            return format!("mpv error {code}");
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}
