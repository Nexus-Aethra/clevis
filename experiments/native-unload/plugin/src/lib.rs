use std::ffi::c_void;
use std::os::raw::c_int;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginApi {
    pub init: unsafe extern "C" fn() -> *mut c_void,
    pub run: unsafe extern "C" fn(*mut c_void, u32, usize) -> c_int,
    pub destroy: unsafe extern "C" fn(*mut c_void),
}

struct Instance;

fn touch_pages(ptr: *mut u8, size: usize) {
    let mut offset = 0usize;
    while offset < size {
        unsafe {
            *ptr.add(offset) = (offset / 4096) as u8;
        }
        offset += 4096;
    }
}

unsafe extern "C" fn init() -> *mut c_void {
    Box::into_raw(Box::new(Instance)).cast()
}

unsafe extern "C" fn run(_instance: *mut c_void, mode: u32, size: usize) -> c_int {
    match mode {
        0 => 0,
        1 => {
            let mut data = vec![0u8; size];
            touch_pages(data.as_mut_ptr(), size);
            std::hint::black_box(data.as_ptr());
            0
        }
        2 => {
            let mut data = vec![0u8; size];
            touch_pages(data.as_mut_ptr(), size);
            std::hint::black_box(data.as_ptr());
            std::mem::forget(data);
            0
        }
        3 => {
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return -1;
            }
            touch_pages(ptr as *mut u8, size);
            unsafe {
                libc::munmap(ptr, size);
            }
            0
        }
        4 => {
            let handle = std::thread::spawn(|| {
                std::hint::black_box(42u8);
            });
            if handle.join().is_err() {
                return -3;
            }
            0
        }
        5 => {
            let ptr = unsafe { libc::malloc(size) };
            if ptr.is_null() {
                return -1;
            }
            touch_pages(ptr as *mut u8, size);
            unsafe {
                libc::free(ptr);
            }
            0
        }
        6 => {
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return -1;
            }
            touch_pages(ptr as *mut u8, size);
            let _ = ptr;
            0
        }
        _ => -2,
    }
}

unsafe extern "C" fn destroy(instance: *mut c_void) {
    if !instance.is_null() {
        drop(Box::from_raw(instance.cast::<Instance>()));
    }
}

#[no_mangle]
pub extern "C" fn clevis_experiment_entry() -> PluginApi {
    PluginApi { init, run, destroy }
}
