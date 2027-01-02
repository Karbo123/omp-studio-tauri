//! Windows single-instance lock keyed by `STUDIO_USER_DATA`, matching Electron's
//! `requestSingleInstanceLock` (which is scoped to userData) instead of the bundle identifier.
//! A named mutex + hidden message window forwards "show main" to the first instance. This is the
//! Windows-only replacement for `tauri-plugin-single-instance`; Linux/macOS keep the plugin.
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use sha2::{Digest, Sha256};
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{AppHandle, Manager, Wry};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        DataExchange::COPYDATASTRUCT,
        LibraryLoader::GetModuleHandleW,
        Threading::{CreateMutexW, ReleaseMutex},
    },
    UI::WindowsAndMessaging::{
        self as w32wm, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow,
        FindWindowW, GetWindowThreadProcessId, RegisterClassExW, SendMessageTimeoutW,
        CREATESTRUCTW, GWLP_USERDATA, GWL_STYLE, SMTO_NORMAL, WINDOW_LONG_PTR_INDEX, WM_COPYDATA,
        WM_CREATE, WM_DESTROY, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT, WS_OVERLAPPED, WS_POPUP, WS_VISIBLE,
    },
};

const FORWARD_TIMEOUT_MS: u32 = 10_000;
const WM_COPYDATA_SINGLE_INSTANCE_DATA: usize = 1543;

struct InstanceLock {
    mutex: isize,
    window: isize,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.mutex as _);
            CloseHandle(self.mutex as _);
            DestroyWindow(self.window as _);
        }
    }
}

struct UserData {
    app: AppHandle<Wry>,
}

impl UserData {
    unsafe fn from_hwnd_raw(hwnd: HWND) -> *mut Self {
        unsafe { get_window_long_ptr_w(hwnd, GWLP_USERDATA) as *mut Self }
    }

    unsafe fn from_hwnd<'a>(hwnd: HWND) -> &'a mut Self {
        unsafe { &mut *Self::from_hwnd_raw(hwnd) }
    }
}

fn instance_key_for(user_data: &std::path::Path) -> String {
    let user_data = crate::tasks::pool::path_key_of(&user_data.to_string_lossy());
    let mut hasher = Sha256::new();
    hasher.update(user_data.as_bytes());
    let digest = hasher.finalize();
    format!("omp-studio-{}", &format!("{digest:x}")[..24])
}

fn instance_key() -> String {
    instance_key_for(&crate::paths::Paths::resolve().user_data)
}

pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("instance-lock")
        .setup(|app, _api| {
            let key = instance_key();
            let class_name = encode_wide(format!("{key}-sic"));
            let window_name = encode_wide(format!("{key}-siw"));
            let mutex_name = encode_wide(format!("{key}-sim"));

            let mutex = unsafe {
                CreateMutexW(
                    std::ptr::null(),
                    true.into(),
                    mutex_name.as_ptr(),
                )
            };

            if mutex.is_null() {
                log::error!(
                    "single-instance: CreateMutexW failed (error {})",
                    unsafe { GetLastError() }
                );
                return Err("the single-instance lock could not be created".into());
            }
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    // The first instance publishes the mutex before creating its target window.
                    let mut hwnd = std::ptr::null_mut();
                    for _ in 0..40 {
                        hwnd = FindWindowW(class_name.as_ptr(), window_name.as_ptr());
                        if !hwnd.is_null() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(25));
                    }
                    if !hwnd.is_null() {
                        let mut pid = 0;
                        GetWindowThreadProcessId(hwnd, &mut pid);
                        if pid != 0 {
                            AllowSetForegroundWindow(pid);
                        }
                        let mut data = std::env::current_dir()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        for arg in std::env::args_os() {
                            data.push('\0');
                            data.push_str(&arg.to_string_lossy());
                        }
                        let bytes = data.as_bytes();
                        let cds = COPYDATASTRUCT {
                            dwData: WM_COPYDATA_SINGLE_INSTANCE_DATA,
                            cbData: bytes.len() as _,
                            lpData: bytes.as_ptr() as _,
                        };
                        let sent = SendMessageTimeoutW(
                            hwnd,
                            WM_COPYDATA,
                            0,
                            &cds as *const _ as _,
                            SMTO_NORMAL,
                            FORWARD_TIMEOUT_MS,
                            std::ptr::null_mut(),
                        );
                        if sent == 0 {
                            log::warn!(
                                "single-instance: forwarding arguments timed out (error {})",
                                GetLastError()
                            );
                        }
                    } else {
                        log::warn!(
                            "single-instance: an instance owns the mutex but no target window appeared"
                        );
                    }
                    std::process::exit(0);
                }
            }

            let userdata = Box::into_raw(Box::new(UserData {
                app: app.clone(),
            }));
            let window = create_event_target_window(&class_name, &window_name, userdata);
            if window.is_null() {
                unsafe { CloseHandle(mutex as _) };
                return Err("the single-instance window could not be created".into());
            }
            app.manage(InstanceLock {
                mutex: mutex as _,
                window: window as _,
            });
            Ok(())
        })
        .build()
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let create_struct = unsafe { &*(lparam as *const CREATESTRUCTW) };
            let userdata = create_struct.lpCreateParams as *const UserData;
            unsafe { set_window_long_ptr_w(hwnd, GWLP_USERDATA, userdata as _) };
            0
        }
        WM_COPYDATA => {
            let userdata = unsafe { UserData::from_hwnd(hwnd) };
            crate::show_main(&userdata.app);
            1
        }
        WM_DESTROY => {
            let userdata = unsafe { UserData::from_hwnd_raw(hwnd) };
            drop(unsafe { Box::from_raw(userdata) });
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_event_target_window(
    class_name: &[u16],
    window_name: &[u16],
    userdata: *const UserData,
) -> HWND {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&class);

        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            window_name.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            userdata as _,
        );
        set_window_long_ptr_w(hwnd, GWL_STYLE, (WS_VISIBLE | WS_POPUP) as isize);
        hwnd
    }
}

fn encode_wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value
        .as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(target_pointer_width = "32")]
unsafe fn set_window_long_ptr_w(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX, value: isize) -> isize {
    unsafe { w32wm::SetWindowLongW(hwnd, index, value as _) as _ }
}

#[cfg(target_pointer_width = "64")]
unsafe fn set_window_long_ptr_w(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX, value: isize) -> isize {
    unsafe { w32wm::SetWindowLongPtrW(hwnd, index, value) }
}

#[cfg(target_pointer_width = "32")]
unsafe fn get_window_long_ptr_w(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX) -> isize {
    unsafe { w32wm::GetWindowLongW(hwnd, index) as _ }
}

#[cfg(target_pointer_width = "64")]
unsafe fn get_window_long_ptr_w(hwnd: HWND, index: WINDOW_LONG_PTR_INDEX) -> isize {
    unsafe { w32wm::GetWindowLongPtrW(hwnd, index) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_by_user_data() {
        let first = instance_key_for(std::path::Path::new(r"C:\data\one"));
        let same = instance_key_for(std::path::Path::new(r"C:\data\one"));
        let other = instance_key_for(std::path::Path::new(r"C:\data\two"));
        assert_eq!(first, same);
        assert_ne!(first, other);
        assert!(first.starts_with("omp-studio-"));
        assert_eq!(first.len(), "omp-studio-".len() + 24);
    }
}
