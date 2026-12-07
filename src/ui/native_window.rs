use glib::translate::ToGlibPtr;
use gtk::prelude::*;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
};

/// Apply a programmatic client size to an already mapped frameless window.
/// GTK's Win32 backend can retain the old surface size after hiding a large
/// child, even after set_default_size updates the requested geometry.
pub fn resize_client(window: &gtk::ApplicationWindow, width: i32, height: i32) {
    let Some(surface) = window.surface() else {
        return;
    };
    // GDK owns the HWND; resolve it from this exact surface, not a window title.
    extern "C" {
        fn gdk_win32_surface_get_handle(
            surface: *mut gdk4::ffi::GdkSurface,
        ) -> *mut std::ffi::c_void;
    }
    let handle = HWND(unsafe { gdk_win32_surface_get_handle(surface.to_glib_none().0) });
    if handle.is_invalid() {
        return;
    }
    let mut outer = RECT::default();
    let mut client = RECT::default();
    unsafe {
        if GetWindowRect(handle, &mut outer).is_err() || GetClientRect(handle, &mut client).is_err()
        {
            return;
        }
        let scale = window.scale_factor();
        let border_w = (outer.right - outer.left) - (client.right - client.left);
        let border_h = (outer.bottom - outer.top) - (client.bottom - client.top);
        let _ = SetWindowPos(
            handle,
            None,
            0,
            0,
            width * scale + border_w,
            height * scale + border_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn find_owned(title: &str) -> Option<HWND> {
    struct Search<'a> {
        title: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn visit(window: HWND, parameter: LPARAM) -> BOOL {
        let search = &mut *(parameter.0 as *mut Search<'_>);
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        if process != std::process::id() {
            return BOOL(1);
        }
        let mut title = [0u16; 512];
        let length = GetWindowTextW(window, &mut title);
        if length > 0 && String::from_utf16_lossy(&title[..length as usize]) == search.title {
            search.found = Some(window);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut search = Search { title, found: None };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search<'_> as isize));
    }
    search.found
}
