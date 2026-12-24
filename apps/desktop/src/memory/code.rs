//! Lets go of the code only a window needs.
//!
//! WebKit's libraries are more than 100 MB, of which a window reads about a third. Those pages count as
//! ours as long as we refer to them, although they are only copies of files. Once we no longer do, the
//! system may use the memory for something else whenever it likes. The next window finds them in the
//! cache of the system or else on the disk.

use std::ffi::{CStr, c_int, c_void};

/// A library that changes its own code, like those for OpenGL, must not be here: the changes would be
/// lost.
const LIBRARIES: [&[u8]; 3] = [b"libwebkit2gtk-", b"libjavascriptcoregtk-", b"libgtk-3"];

/// May be called at any time. Who needs a page again gets it, just a little later.
pub fn let_go() {
    // SAFETY: `visit` has the type the C library asks for, and the null is only handed through to it.
    #[allow(unsafe_code)]
    unsafe {
        libc::dl_iterate_phdr(Some(visit), std::ptr::null_mut());
    }
}

/// Called for each library, none of which can be unloaded until we are through.
#[allow(unsafe_code)]
unsafe extern "C" fn visit(library: *mut libc::dl_phdr_info, _: usize, _: *mut c_void) -> c_int {
    // SAFETY: the C library passes a valid description. The name is null or ends with a zero.
    let (library, path) = unsafe {
        let library = &*library;
        if library.dlpi_name.is_null() || library.dlpi_phdr.is_null() {
            return 0;
        }
        (library, CStr::from_ptr(library.dlpi_name).to_bytes())
    };
    let name = path.rsplit(|b| *b == b'/').next().unwrap_or_default();
    if !LIBRARIES.iter().any(|l| name.starts_with(l)) {
        return 0;
    }
    // SAFETY: that many parts are described there.
    let parts =
        unsafe { std::slice::from_raw_parts(library.dlpi_phdr, usize::from(library.dlpi_phnum)) };
    // What may be written holds addresses that were filled in when the library was loaded.
    for part in parts
        .iter()
        .filter(|p| p.p_type == libc::PT_LOAD && p.p_flags & libc::PF_W == 0)
    {
        let start = library.dlpi_addr.wrapping_add(part.p_vaddr) as usize;
        let end = start.wrapping_add(part.p_memsz as usize);
        let page = page_size();
        let (start, end) = (start.next_multiple_of(page), end - end % page);
        if start < end {
            // SAFETY: whole pages of a file that this process cannot write to, and so has not changed.
            // They are read again when somebody comes across them, code that runs right now included.
            unsafe { libc::madvise(start as *mut c_void, end - start, libc::MADV_DONTNEED) };
        }
    }
    0
}

fn page_size() -> usize {
    // SAFETY: asks for a number.
    #[allow(unsafe_code)]
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(size).unwrap_or(4096).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much of the code of WebKit this process refers to, in KB.
    fn in_memory() -> u64 {
        let maps = std::fs::read_to_string("/proc/self/smaps").unwrap();
        let mut ours = false;
        let mut sum = 0;
        for line in maps.lines() {
            if let Some(size) = line.strip_prefix("Rss:") {
                if ours {
                    sum += size.trim_end_matches("kB").trim().parse::<u64>().unwrap();
                }
            } else if line.contains("-p ") || line.contains("xp ") {
                ours = line.contains("libwebkit2gtk-") && line.contains(" r-xp ");
            }
        }
        sum
    }

    #[test]
    fn the_code_is_gone_and_comes_back() {
        // One of the few things to ask WebKit for without a display.
        #[allow(unsafe_code)]
        let version = || unsafe { webkit2gtk_sys::webkit_get_major_version() };
        assert_eq!(version(), 2);
        assert!(in_memory() > 0);
        let_go();
        assert_eq!(in_memory(), 0);
        assert_eq!(version(), 2);
        assert!(in_memory() > 0);
    }
}
