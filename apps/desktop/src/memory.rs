//! Giving memory back after the window has gone. The next one can be days away.

// Elsewhere code may contain addresses that were filled in when it was loaded.
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod code;

#[cfg(target_os = "linux")]
pub fn trim() {
    // The C library keeps what was freed for later.
    // SAFETY: may be called at any time from any thread.
    #[allow(unsafe_code)]
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
    #[cfg(target_pointer_width = "64")]
    code::let_go();
}

/// The systems do this themselves.
#[cfg(not(target_os = "linux"))]
pub fn trim() {}

/// Every thread that allocates gets a pool of its own, which it never gives back. Two are enough for
/// a program that waits most of the time. Call it before other threads exist.
pub fn frugal() {
    // SAFETY: only this thread runs.
    #[allow(unsafe_code)]
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}
