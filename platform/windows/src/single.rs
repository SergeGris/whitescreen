//! One running instance, and how a second one talks to it.
//!
//! The GTK build gets this from `GApplication`: a second `whitescreen` does
//! not open a rival window, it hands its command line to the one already
//! running and exits. That is what makes the app usable from a keybind --
//! `whitescreen --color red --show` on one key and `whitescreen --hide` on
//! another, both reaching the same window.
//!
//! Windows has no such service, so it is three pieces: a named mutex to ask
//! whether anybody is there, `FindWindowW` on the control window's class to
//! find them, and `WM_COPYDATA` to hand over the arguments. The arguments
//! rather than a parsed structure, because then both instances parse with
//! the same `cli::parse` and cannot disagree about what was asked for.
//!
//! What is *not* done is exclusion. A second instance that was given work
//! to do forwards it and exits, but an instance that cannot find a window
//! -- one started while the first is still putting its own up, or one whose
//! window has gone -- carries on and does the work itself. Refusing would
//! turn a race into a command that silently did nothing, and a colour that
//! appears twice is better than one that never appears.

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SW_RESTORE, SendMessageW, SetForegroundWindow, ShowWindow, WM_COPYDATA,
};
use windows::core::{PCWSTR, w};

/// Tells our own `WM_COPYDATA` apart from anybody else's.
///
/// A window receiving one of these has no way to know who sent it, so the
/// tag is checked before the bytes are believed.
pub const COPYDATA_TAG: usize = 0x5753_4348;

/// The name the one instance holds while it is running.
///
/// `Local\` rather than `Global\`: two people logged into the same machine
/// each get their own instance, which is what they would expect -- the
/// alternative is one of them silently driving the other's screens.
const MUTEX_NAME: PCWSTR = w!(r"Local\io.github.SergeGris.WhiteScreen.instance");

/// Held for as long as this process is the one instance.
///
/// Dropping it is what lets the next one take over, so it lives as long as
/// the window does. Windows closes the handle when the process ends however
/// it ends, so a crash releases it too.
pub struct Instance {
    _handle: HANDLE,
}

/// Claim the right to be the running instance.
///
/// `Ok(Some(..))` when this process is the first; `Ok(None)` when another
/// already holds it. An error means Windows would not say, and the caller
/// should carry on as though it were alone -- a tool that refuses to run
/// because it cannot find a mutex is worse than two windows.
pub fn claim() -> windows::core::Result<Option<Instance>> {
    // Safety: the name is a static wide string; the handle is ours.
    let handle = unsafe { CreateMutexW(None, false, MUTEX_NAME) }?;
    // The mutex comes back either way; what differs is the last error.
    // Safety: read straight after the call that set it, on this thread.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // Closed by the Drop below: the handle is real, it is simply not
        // the first one.
        return Ok(None);
    }
    Ok(Some(Instance { _handle: handle }))
}

impl Drop for Instance {
    fn drop(&mut self) {
        // Safety: the handle came from CreateMutexW and is closed once.
        let _ = unsafe { CloseHandle(self._handle) };
    }
}

/// Hand `args` to the window already running.
///
/// True when a window took them. False when there was none to find, which
/// leaves the caller to do the work itself.
pub fn forward(args: &[String]) -> bool {
    let Ok(target) = (unsafe { FindWindowW(crate::window::CLASS_NAME, None) }) else {
        return false;
    };
    if target.is_invalid() {
        return false;
    }

    // Tab-separated rather than space-separated: an argument may contain a
    // space -- a monitor is called "Dell U2415" -- and may not contain a
    // tab, because no command line Windows hands us can.
    let joined = args.join("\t");
    let wide: Vec<u16> = joined.encode_utf16().collect();
    let data = COPYDATASTRUCT {
        dwData: COPYDATA_TAG,
        cbData: std::mem::size_of_val(wide.as_slice()) as u32,
        lpData: wide.as_ptr() as *mut _,
    };

    // Safety: WM_COPYDATA is synchronous by contract -- the receiver has
    // copied what it wants before this returns -- which is what makes
    // lending it a pointer into our own memory sound.
    let answered = unsafe {
        SendMessageW(target, WM_COPYDATA, Some(WPARAM(0)), Some(LPARAM(&raw const data as isize)))
    };
    answered.0 != 0
}

/// Bring the running instance's window to the front.
///
/// What a second bare `whitescreen.exe` does: the app is already open, so
/// the useful thing is to show it rather than to open another.
pub fn raise() -> bool {
    let Ok(target) = (unsafe { FindWindowW(crate::window::CLASS_NAME, None) }) else {
        return false;
    };
    if target.is_invalid() {
        return false;
    }
    unsafe {
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        let _ = SetForegroundWindow(target);
    }
    true
}

/// The arguments out of a `WM_COPYDATA`, if it is one of ours.
///
/// # Safety
///
/// `lparam` must be the one the message carried: a `COPYDATASTRUCT` whose
/// `lpData` is valid for `cbData` bytes. Anything else is another
/// application's message, which is why the tag is checked first.
pub unsafe fn received(lparam: LPARAM) -> Option<Vec<String>> {
    if lparam.0 == 0 {
        return None;
    }
    let data = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
    if data.dwData != COPYDATA_TAG || data.lpData.is_null() {
        return None;
    }
    // Whole UTF-16 code units only; a half one is not something we sent.
    let units = data.cbData as usize / size_of::<u16>();
    let wide = unsafe { std::slice::from_raw_parts(data.lpData as *const u16, units) };
    let joined = String::from_utf16_lossy(wide);
    Some(split(&joined))
}

/// Undo `forward`'s joining.
///
/// Separate from the unsafe part so that the splitting is testable on any
/// platform, which is where the interesting edge is: an argument that is
/// empty, and a command line that is.
pub fn split(joined: &str) -> Vec<String> {
    if joined.is_empty() {
        return Vec::new();
    }
    joined.split('\t').map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_round_trip() {
        for args in [
            vec![],
            vec!["--hide".to_string()],
            vec!["--color".to_string(), "red".to_string()],
            // The case that rules out joining on spaces.
            vec!["--monitor".to_string(), "Dell U2415".to_string()],
            vec!["--queue".to_string(), "white,black, red".to_string()],
            // And one that rules out treating empty as absent.
            vec!["--color".to_string(), String::new()],
        ] {
            assert_eq!(split(&args.join("\t")), args, "{args:?}");
        }
    }
}
