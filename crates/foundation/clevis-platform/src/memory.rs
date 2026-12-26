//! Anonymous writable memory shared between plugins in the same host process.
//!
//! This is intentionally process-local zero-copy memory. Cross-process shared
//! memory for worker-based plugins requires a file/section-backed mapping and
//! is not provided by this helper.

use std::io;

/// Allocate zero-initialized anonymous read/write memory of `len` bytes.
///
/// # Safety
/// The returned pointer must be released with [`unmap_anonymous`] using the
/// same length.
pub unsafe fn map_anonymous(len: usize) -> io::Result<*mut u8> {
    if len == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "anonymous mapping size must be > 0",
        ));
    }
    #[cfg(unix)]
    {
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(ptr.cast())
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{
            VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE,
        };
        let ptr = VirtualAlloc(
            std::ptr::null_mut(),
            len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(ptr.cast())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "anonymous mappings are unsupported on this target",
        ))
    }
}

/// Release a mapping returned by [`map_anonymous`].
///
/// # Safety
/// `ptr` must come from [`map_anonymous`] and must not be used afterwards.
pub unsafe fn unmap_anonymous(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    #[cfg(unix)]
    {
        libc::munmap(ptr.cast(), len);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{VirtualFree, MEM_RELEASE};
        let _ = len;
        VirtualFree(ptr.cast(), 0, MEM_RELEASE);
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (ptr, len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_mapping_is_writable_and_zeroed() {
        unsafe {
            let ptr = map_anonymous(64).unwrap();
            let slice = std::slice::from_raw_parts(ptr, 64);
            assert!(slice.iter().all(|byte| *byte == 0));
            std::ptr::copy_nonoverlapping(b"hello".as_ptr(), ptr, 5);
            assert_eq!(std::slice::from_raw_parts(ptr, 5), b"hello");
            unmap_anonymous(ptr, 64);
        }
        assert!(unsafe { map_anonymous(0) }.is_err());
    }
}
