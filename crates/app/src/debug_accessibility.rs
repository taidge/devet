//! Read the platform signal when resolving Auto. An explicit workspace setting
//! can override this signal for assistive technology the OS does not report.

#[cfg(windows)]
pub(super) fn screen_reader() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETSCREENREADER, SystemParametersInfoW};
    let mut active: windows_sys::core::BOOL = 0;
    // SAFETY: SPI_GETSCREENREADER writes one BOOL synchronously to pvParam.
    // uiParam and the update flags are both zero for a read-only query.
    let ok = unsafe { SystemParametersInfoW(SPI_GETSCREENREADER, 0, (&raw mut active).cast(), 0) };
    ok != 0 && active != 0
}

#[cfg(not(windows))]
pub(super) fn screen_reader() -> bool {
    // Glory does not currently expose an assistive-technology attachment signal.
    false
}
