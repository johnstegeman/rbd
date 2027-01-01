//! Whether stdout interprets ANSI sequences (§1.2 of the text-output design).
//!
//! Off Windows the answer is always yes. On Windows the console mode itself
//! answers, through a small kernel32 shim with no crate; when the probe turns
//! virtual-terminal processing on, the returned guard restores the original
//! mode on drop.

#[cfg(not(windows))]
pub struct ConsoleGuard;

#[cfg(not(windows))]
pub fn probe_ansi() -> (bool, Option<ConsoleGuard>) {
    (true, None)
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn GetConsoleMode(h_console_handle: *mut c_void, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: *mut c_void, dw_mode: u32) -> i32;
    }

    /// Restores the console mode on drop.
    pub struct ConsoleGuard {
        handle: *mut c_void,
        original: u32,
    }

    impl Drop for ConsoleGuard {
        fn drop(&mut self) {
            unsafe {
                SetConsoleMode(self.handle, self.original);
            }
        }
    }

    /// Ask the console whether it interprets ANSI sequences; turn the mode on
    /// when it does not yet.
    pub fn probe_ansi() -> (bool, Option<ConsoleGuard>) {
        unsafe {
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut mode = 0u32;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return (false, None);
            }
            if mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
                return (true, None);
            }
            if SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0 {
                (
                    true,
                    Some(ConsoleGuard {
                        handle,
                        original: mode,
                    }),
                )
            } else {
                (false, None)
            }
        }
    }
}

#[cfg(windows)]
pub use windows::{probe_ansi, ConsoleGuard};

#[cfg(test)]
mod tests {
    use super::*;

    /// The probe answers with a bool and a guard that drops cleanly, on every
    /// platform. Its value is never asserted: under test stdout may not be a
    /// console.
    #[test]
    fn probe_returns_a_bool_and_a_droppable_guard() {
        let (supported, guard) = probe_ansi();
        let _: bool = supported;
        // On Windows the guard's Drop restores the console mode; off Windows
        // there is nothing to restore, which clippy flags.
        #[allow(clippy::drop_non_drop)]
        drop(guard);
    }
}
