//! Keeps the memory of this process to itself. It holds the master key, passwords and mail.
//!
//! The webview's own processes start afresh and are not covered, except by the limit on core dumps. For
//! what they could do to others see `webview::environment`.

/// Call this first. Afterwards nothing that happens to the process ends up in a file, and other
/// programs of the same user can neither attach to it nor read its memory.
///
/// On Linux this has a price: the desktop portal refuses to talk to programs it cannot inspect. That
/// is why files are chosen and colour schemes found without it.
pub fn harden() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, setrlimit};
        // Inherited, so the webview's processes, which hold the mail on the screen, leave none either.
        let _ = setrlimit(
            Resource::Core,
            Rlimit {
                current: Some(0),
                maximum: Some(0),
            },
        );
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{DumpableBehavior, set_dumpable_behavior};
        let _ = set_dumpable_behavior(DumpableBehavior::NotDumpable);
    }
    #[cfg(windows)]
    windows::keep_reports_small();
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::System::ErrorReporting::{
        WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags,
    };

    /// Windows sends reports about crashes to Microsoft if the user has agreed to that.
    #[allow(unsafe_code)]
    pub fn keep_reports_small() {
        // SAFETY: takes a number and changes a setting of this process.
        unsafe { WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP) };
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #[test]
    fn no_dumps_and_no_debuggers() {
        super::harden();
        let limits = std::fs::read_to_string("/proc/self/limits").unwrap();
        let core = limits
            .lines()
            .find(|l| l.starts_with("Max core file size"))
            .unwrap();
        assert_eq!(
            core.split_whitespace().filter(|w| *w == "0").count(),
            2,
            "{core}"
        );
        assert_eq!(
            rustix::process::dumpable_behavior().unwrap(),
            rustix::process::DumpableBehavior::NotDumpable
        );
    }
}
