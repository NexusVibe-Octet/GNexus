//! Native Windows back-ends (Win32 via `windows-sys`).

pub mod afterburner;
pub mod audio;
pub mod elevate;
pub mod foreground;
pub mod gamepad;
pub mod injector;
pub mod media;
pub mod recorder;

/// Run this process at high priority. A game that keeps every core busy made Windows
/// hold back the G13 threads at normal priority: keys waited 6 ms in the median and
/// over 60 ms one time in ten (up to 0.7 s); at high priority, 0.3 ms and 0.5 ms
/// (measured in game). G Nexus itself uses well under 1 % of the CPU.
pub fn raise_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, HIGH_PRIORITY_CLASS, SetPriorityClass};
    // SAFETY: the pseudo-handle of the current process needs no closing.
    if unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) } == 0 {
        log::warn!("could not raise the process priority");
    }
}

/// Paths (lower case) of the HID interfaces present, from the system's own list: no device
/// is opened or sent anything. `None` if it cannot be read.
pub fn hid_interfaces() -> Option<Vec<String>> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW,
        CR_BUFFER_SMALL, CR_SUCCESS,
    };
    use windows_sys::core::GUID;
    /// GUID_DEVINTERFACE_HID
    const HID: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);
    // the list may grow between the two calls
    for _ in 0..4 {
        let mut len = 0u32;
        // SAFETY: valid out-pointer and GUID; no device filter.
        let r = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut len, &HID, std::ptr::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        };
        if r != CR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        // SAFETY: the buffer holds `len` characters.
        let r = unsafe {
            CM_Get_Device_Interface_ListW(&HID, std::ptr::null(), buf.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        };
        match r {
            CR_SUCCESS => {
                // NUL-terminated strings, one after the other
                return Some(
                    buf.split(|&c| c == 0)
                        .filter(|s| !s.is_empty())
                        .map(|s| String::from_utf16_lossy(s).to_lowercase())
                        .collect(),
                );
            }
            CR_BUFFER_SMALL => {}
            _ => return None,
        }
    }
    None
}

/// Position of the mouse cursor on the desktop.
pub fn cursor_position() -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: valid out-pointer.
    (unsafe { GetCursorPos(&mut p) } != 0).then_some((p.x, p.y))
}
