use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId};

pub fn find_owned(title: &str) -> Option<HWND> {
    struct Search<'a> { title: &'a str, found: Option<HWND> }
    unsafe extern "system" fn visit(window: HWND, parameter: LPARAM) -> BOOL {
        let search = &mut *(parameter.0 as *mut Search<'_>);
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        if process != std::process::id() { return BOOL(1); }
        let mut title = [0u16; 512];
        let length = GetWindowTextW(window, &mut title);
        if length > 0 && String::from_utf16_lossy(&title[..length as usize]) == search.title {
            search.found = Some(window);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut search = Search { title, found: None };
    unsafe { let _ = EnumWindows(Some(visit), LPARAM(&mut search as *mut Search<'_> as isize)); }
    search.found
}
