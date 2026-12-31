//! Local byte-stream transport for out-of-process plugin workers.
//!
//! This is the transport behind `plugin-bridge`, its embedded worker runtime and the
//! host-side `BridgeClient`. The high-level contract is identical on both
//! platforms:
//!
//! - the listener is private to the current user;
//! - [`LocalStream::peer_credentials`] reports the peer process id and whether
//!   it runs under the same user;
//! - streams are bidirectional byte streams that can be cloned for concurrent
//!   reading and writing.
//!
//! Unix uses a filesystem Unix-domain socket (`0600`, `SO_PEERCRED`). Windows
//! uses a named pipe under `\\.\pipe\` whose name is derived from the logical
//! endpoint path and the current user SID, with a protected DACL granting only
//! the current user and SYSTEM, `PIPE_REJECT_REMOTE_CLIENTS`, and peer identity
//! from `GetNamedPipeClientProcessId` plus a token-user SID comparison.

use std::io::{self, Read, Write};
use std::path::Path;

/// Identity of the connected peer as reported by the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerCredentials {
    /// Process id of the peer when the platform exposes it reliably.
    pub pid: Option<u32>,
    /// True when the peer runs under the same user account as this process.
    pub same_user: bool,
}

#[cfg(unix)]
mod imp {
    use super::*;
    use crate::fs::{ensure_private_dir, restrict_file};
    use std::fs;
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[cfg(target_os = "linux")]
    type WakeFd = i32;
    #[cfg(not(target_os = "linux"))]
    type WakeFd = ();

    #[cfg(target_os = "linux")]
    fn create_wakeup() -> io::Result<WakeFd> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(fd)
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn create_wakeup() -> io::Result<WakeFd> {
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn signal_wakeup(fd: WakeFd) {
        let value: u64 = 1;
        unsafe {
            libc::write(
                fd,
                (&value as *const u64).cast(),
                std::mem::size_of::<u64>(),
            );
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn signal_wakeup(_fd: WakeFd) {}

    #[cfg(target_os = "linux")]
    fn drain_wakeup(fd: WakeFd) {
        let mut value: u64 = 0;
        unsafe {
            libc::read(
                fd,
                (&mut value as *mut u64).cast(),
                std::mem::size_of::<u64>(),
            );
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn drain_wakeup(_fd: WakeFd) {}

    #[cfg(target_os = "linux")]
    fn close_wakeup(fd: WakeFd) {
        unsafe {
            libc::close(fd);
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn close_wakeup(_fd: WakeFd) {}

    fn listener_closed() -> io::Error {
        io::Error::new(io::ErrorKind::Interrupted, "listener closed")
    }

    pub struct LocalListener {
        inner: Arc<ListenerInner>,
    }

    struct ListenerInner {
        listener: UnixListener,
        path: PathBuf,
        closed: AtomicBool,
        wake: WakeFd,
    }

    impl Drop for ListenerInner {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
            close_wakeup(self.wake);
        }
    }

    pub struct LocalStream {
        stream: UnixStream,
    }

    impl LocalListener {
        pub fn bind(path: &Path) -> io::Result<Self> {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    ensure_private_dir(parent)?;
                }
            }
            if path.exists() {
                fs::remove_file(path)?;
            }
            let listener = UnixListener::bind(path)?;
            restrict_file(path)?;
            listener.set_nonblocking(true)?;
            let wake = create_wakeup()?;
            Ok(Self {
                inner: Arc::new(ListenerInner {
                    listener,
                    path: path.to_path_buf(),
                    closed: AtomicBool::new(false),
                    wake,
                }),
            })
        }

        pub fn accept(&self) -> io::Result<LocalStream> {
            loop {
                if self.inner.closed.load(Ordering::Acquire) {
                    return Err(listener_closed());
                }
                let mut poll_fds = vec![libc::pollfd {
                    fd: self.inner.listener.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                }];
                #[cfg(target_os = "linux")]
                poll_fds.push(libc::pollfd {
                    fd: self.inner.wake,
                    events: libc::POLLIN,
                    revents: 0,
                });
                // Linux blocks until a connection or the wake eventfd fires;
                // other Unix targets fall back to a short poll timeout.
                let timeout = if cfg!(target_os = "linux") { -1 } else { 50 };
                let ready = unsafe {
                    libc::poll(
                        poll_fds.as_mut_ptr(),
                        poll_fds.len() as libc::nfds_t,
                        timeout,
                    )
                };
                if ready < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error);
                }
                #[cfg(target_os = "linux")]
                if poll_fds.get(1).is_some_and(|fd| fd.revents != 0) {
                    drain_wakeup(self.inner.wake);
                }
                if self.inner.closed.load(Ordering::Acquire) {
                    return Err(listener_closed());
                }
                if ready == 0 {
                    continue;
                }
                match self.inner.listener.accept() {
                    Ok((stream, _)) => {
                        // Some Unix kernels inherit O_NONBLOCK on accepted
                        // sockets; connected streams are always blocking.
                        stream.set_nonblocking(false)?;
                        return Ok(LocalStream { stream });
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
        }

        /// Wake a blocked `accept` and cause it to return `Interrupted`.
        /// Idempotent and safe to call from another thread.
        pub fn close(&self) {
            self.inner.closed.store(true, Ordering::Release);
            signal_wakeup(self.inner.wake);
        }
    }

    impl LocalStream {
        pub fn connect(path: &Path) -> io::Result<Self> {
            UnixStream::connect(path).map(|stream| Self { stream })
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            self.stream.try_clone().map(|stream| Self { stream })
        }

        /// Wake any blocked read/write on this stream from another thread.
        pub fn shutdown(&self) -> io::Result<()> {
            self.stream.shutdown(std::net::Shutdown::Both)
        }

        #[cfg(any(target_os = "linux", target_os = "android"))]
        pub fn peer_credentials(&self) -> io::Result<PeerCredentials> {
            let fd = self.stream.as_raw_fd();
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let rc = unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&mut cred as *mut libc::ucred).cast(),
                    &mut len,
                )
            };
            if rc != 0 || len as usize != std::mem::size_of::<libc::ucred>() {
                return Err(io::Error::last_os_error());
            }
            Ok(PeerCredentials {
                pid: Some(cred.pid as u32),
                same_user: cred.uid == unsafe { libc::geteuid() },
            })
        }

        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        pub fn peer_credentials(&self) -> io::Result<PeerCredentials> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "peer credentials are only implemented on Linux; supported OS matrix is Linux and Windows",
            ))
        }
    }

    impl Read for LocalStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.stream.read(buf)
        }
    }

    impl Write for LocalStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.stream.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.stream.flush()
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::fs::current_user_sid_string;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, DuplicateHandle, LocalFree, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
        ERROR_IO_PENDING, ERROR_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetLengthSid, GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
        GetNamedPipeServerProcessId, WaitNamedPipeW, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcess, OpenProcessToken, SetEvent,
        WaitForMultipleObjects, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    const GENERIC_READ_WRITE: u32 = 0xC000_0000;
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    const PIPE_BUFFER_SIZE: u32 = 64 * 1024;

    struct RawHandle(HANDLE);
    // Handles are process-wide kernel-object references; sharing them between
    // threads is safe.
    unsafe impl Send for RawHandle {}
    unsafe impl Sync for RawHandle {}

    pub struct LocalListener {
        inner: Arc<ListenerInner>,
    }

    struct ListenerInner {
        name: Vec<u16>,
        pending: Mutex<Option<RawHandle>>,
        /// Manual-reset event signaled by [`LocalListener::close`] to wake a
        /// pending `ConnectNamedPipe`.
        stop: RawHandle,
    }

    impl Drop for ListenerInner {
        fn drop(&mut self) {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(handle) = pending {
                unsafe { CloseHandle(handle.0) };
            }
            unsafe { CloseHandle(self.stop.0) };
        }
    }

    pub struct LocalStream {
        handle: RawHandle,
    }

    impl LocalListener {
        pub fn bind(path: &Path) -> io::Result<Self> {
            // The pipe's security comes from its own DACL; the logical path
            // is only hashed into the pipe name and needs no directory on
            // Windows.
            let name = pipe_name(path);
            let first = create_pipe_instance(&name, true)?;
            let stop = create_event()?;
            Ok(Self {
                inner: Arc::new(ListenerInner {
                    name,
                    pending: Mutex::new(Some(first)),
                    stop: RawHandle(stop),
                }),
            })
        }

        pub fn accept(&self) -> io::Result<LocalStream> {
            let inner = &self.inner;
            if event_is_signaled(inner.stop.0) {
                return Err(listener_closed());
            }
            let handle = {
                let mut pending = inner.pending.lock().unwrap_or_else(|e| e.into_inner());
                if event_is_signaled(inner.stop.0) {
                    return Err(listener_closed());
                }
                match pending.take() {
                    Some(handle) => handle,
                    None => create_pipe_instance(&inner.name, false)?,
                }
            };
            let event = match create_event() {
                Ok(event) => event,
                Err(error) => {
                    unsafe { CloseHandle(handle.0) };
                    return Err(error);
                }
            };
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event;
            let immediate = unsafe { ConnectNamedPipe(handle.0, &mut overlapped) };
            if let Err(error) =
                finish_connect(handle.0, &mut overlapped, event, inner.stop.0, immediate)
            {
                unsafe { CloseHandle(handle.0) };
                return Err(error);
            }
            if event_is_signaled(inner.stop.0) {
                unsafe { CloseHandle(handle.0) };
                return Err(listener_closed());
            }
            // Publish the next listening instance before handing out the
            // connected stream so the next client does not observe a gap.
            if let Ok(next) = create_pipe_instance(&inner.name, false) {
                let mut pending = inner.pending.lock().unwrap_or_else(|e| e.into_inner());
                *pending = Some(next);
            }
            Ok(LocalStream { handle })
        }

        /// Wake a blocked `accept` and cause it to return `Interrupted`.
        /// Also closes the idle listening pipe instance when no accept is in
        /// progress, so the pipe name is released as soon as all references
        /// to this listener are gone. Idempotent and safe to call from
        /// another thread.
        pub fn close(&self) {
            let pending = self
                .inner
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(handle) = pending {
                unsafe { CloseHandle(handle.0) };
            }
            unsafe {
                SetEvent(self.inner.stop.0);
            }
        }
    }

    impl LocalStream {
        pub fn connect(path: &Path) -> io::Result<Self> {
            let name = pipe_name(path);
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let handle = unsafe {
                    CreateFileW(
                        name.as_ptr(),
                        GENERIC_READ_WRITE,
                        0,
                        ptr::null(),
                        OPEN_EXISTING,
                        FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                        ptr::null_mut(),
                    )
                };
                if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                    let stream = Self {
                        handle: RawHandle(handle),
                    };
                    // Never send a token to a pipe server owned by another
                    // user: the pipe namespace is global on Windows.
                    verify_server_identity(stream.handle.0)?;
                    return Ok(stream);
                }
                let error = io::Error::last_os_error();
                let code = error.raw_os_error().unwrap_or(0);
                if code == ERROR_PIPE_BUSY as i32 {
                    unsafe { WaitNamedPipeW(name.as_ptr(), 50) };
                } else if code == ERROR_FILE_NOT_FOUND as i32 {
                    std::thread::sleep(Duration::from_millis(10));
                } else {
                    return Err(error);
                }
                if Instant::now() >= deadline {
                    return Err(error);
                }
            }
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            let mut duplicate: HANDLE = ptr::null_mut();
            let current = unsafe { GetCurrentProcess() };
            let ok = unsafe {
                DuplicateHandle(
                    current,
                    self.handle.0,
                    current,
                    &mut duplicate,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                handle: RawHandle(duplicate),
            })
        }

        /// Cancel pending overlapped I/O on this stream from another thread.
        pub fn shutdown(&self) -> io::Result<()> {
            let ok = unsafe { CancelIoEx(self.handle.0, ptr::null()) };
            if ok != 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                return Ok(());
            }
            Err(error)
        }

        pub fn peer_credentials(&self) -> io::Result<PeerCredentials> {
            let mut pid = 0u32;
            let ok = unsafe { GetNamedPipeClientProcessId(self.handle.0, &mut pid) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(PeerCredentials {
                pid: Some(pid),
                same_user: process_user_matches(pid).unwrap_or(false),
            })
        }
    }

    impl Drop for LocalStream {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.handle.0) };
        }
    }

    impl Read for LocalStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let mut read = 0u32;
            let request = buf.len().min(u32::MAX as usize) as u32;
            let event = create_event()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event;
            let immediate = unsafe {
                ReadFile(
                    self.handle.0,
                    buf.as_mut_ptr(),
                    request,
                    &mut read,
                    &mut overlapped,
                )
            };
            match finish_overlapped(self.handle.0, &mut overlapped, event, immediate, read) {
                Ok(bytes) => Ok(bytes as usize),
                Err(error)
                    if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32)
                        || error.raw_os_error() == Some(ERROR_PIPE_NOT_CONNECTED as i32) =>
                {
                    Ok(0)
                }
                Err(error) => Err(error),
            }
        }
    }

    impl Write for LocalStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let mut written = 0u32;
            let request = buf.len().min(u32::MAX as usize) as u32;
            let event = create_event()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = event;
            let immediate = unsafe {
                WriteFile(
                    self.handle.0,
                    buf.as_ptr(),
                    request,
                    &mut written,
                    &mut overlapped,
                )
            };
            finish_overlapped(self.handle.0, &mut overlapped, event, immediate, written)
                .map(|bytes| bytes as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Manual-reset event used as the completion signal of an overlapped I/O.
    fn create_event() -> io::Result<HANDLE> {
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(event)
    }

    /// Complete an overlapped operation started by `ReadFile` / `WriteFile` /
    /// `ConnectNamedPipe` (whose immediate return value and synchronous byte
    /// count are passed in). Closes `event` on all paths.
    fn finish_overlapped(
        handle: HANDLE,
        overlapped: &mut OVERLAPPED,
        event: HANDLE,
        immediate: i32,
        immediate_bytes: u32,
    ) -> io::Result<u32> {
        if immediate != 0 {
            unsafe { CloseHandle(event) };
            return Ok(immediate_bytes);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            unsafe { CloseHandle(event) };
            return Err(error);
        }
        let wait = unsafe { WaitForSingleObject(event, INFINITE) };
        if wait != 0 {
            let wait_error = io::Error::last_os_error();
            unsafe { CloseHandle(event) };
            return Err(wait_error);
        }
        let mut transferred = 0u32;
        let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) };
        unsafe { CloseHandle(event) };
        if ok != 0 {
            Ok(transferred)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn listener_closed() -> io::Error {
        io::Error::new(io::ErrorKind::Interrupted, "listener closed")
    }

    fn event_is_signaled(handle: HANDLE) -> bool {
        unsafe { WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 }
    }

    /// Complete an overlapped `ConnectNamedPipe`, waking on `stop` so that
    /// `LocalListener::close` can cancel a pending accept. Closes `event` on
    /// all paths.
    fn finish_connect(
        handle: HANDLE,
        overlapped: &mut OVERLAPPED,
        event: HANDLE,
        stop: HANDLE,
        immediate: i32,
    ) -> io::Result<()> {
        if immediate != 0 {
            unsafe { CloseHandle(event) };
            return Ok(());
        }
        let error = io::Error::last_os_error();
        let code = error.raw_os_error();
        if code == Some(ERROR_PIPE_CONNECTED as i32) {
            unsafe { CloseHandle(event) };
            return Ok(());
        }
        if code != Some(ERROR_IO_PENDING as i32) {
            unsafe { CloseHandle(event) };
            return Err(error);
        }
        let handles = [event, stop];
        let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
        if wait == WAIT_OBJECT_0 {
            let mut transferred = 0u32;
            let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) };
            let result = if ok != 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
            unsafe { CloseHandle(event) };
            return result;
        }
        if wait == WAIT_OBJECT_0 + 1 {
            unsafe { CancelIoEx(handle, overlapped) };
            // CancelIoEx completes the pending IRP and signals the event; wait
            // for that completion before closing/overwriting the OVERLAPPED.
            let _ = unsafe { WaitForSingleObject(event, INFINITE) };
            let mut transferred = 0u32;
            let _ = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 0) };
            unsafe { CloseHandle(event) };
            return Err(listener_closed());
        }
        let wait_error = if wait == WAIT_FAILED {
            io::Error::last_os_error()
        } else {
            io::Error::other("unexpected WaitForMultipleObjects result")
        };
        unsafe { CloseHandle(event) };
        Err(wait_error)
    }

    /// Verify that the peer on the other end of a connected client pipe runs
    /// under the current user account (the DACL already restricts server
    /// creation to that user, but the global pipe namespace allows squatting
    /// on a stale/absent name by other users or privileged processes).
    fn verify_server_identity(handle: HANDLE) -> io::Result<()> {
        let mut pid = 0u32;
        if unsafe { GetNamedPipeServerProcessId(handle, &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if pid == 0 || !process_user_matches(pid)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("named pipe server pid {pid} is not owned by the current user"),
            ));
        }
        Ok(())
    }

    /// Derive a stable pipe name from the logical endpoint path and the
    /// current user SID (FNV-1a 64-bit; collisions only cause bind failure
    /// because the DACL is private to the current user).
    fn pipe_name(path: &Path) -> Vec<u16> {
        let endpoint = path.to_string_lossy().replace('\\', "/").to_lowercase();
        let sid = current_user_sid_string().unwrap_or_default();
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in sid.bytes().chain([0u8]).chain(endpoint.bytes()) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let name = format!("\\\\.\\pipe\\clevis-{hash:016x}");
        name.encode_utf16().chain(Some(0)).collect()
    }

    fn create_pipe_instance(name: &[u16], first: bool) -> io::Result<RawHandle> {
        let sid = current_user_sid_string()?;
        let sddl = format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)");
        let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut security_descriptor: *mut c_void = ptr::null_mut();
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut security_descriptor,
                ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security_descriptor,
            bInheritHandle: 0,
        };
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER_SIZE,
                PIPE_BUFFER_SIZE,
                0,
                &attributes,
            )
        };
        unsafe { LocalFree(security_descriptor) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(RawHandle(handle))
    }

    fn process_user_matches(pid: u32) -> io::Result<bool> {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut token: HANDLE = ptr::null_mut();
        let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
        if opened == 0 {
            let error = io::Error::last_os_error();
            unsafe { CloseHandle(process) };
            return Err(error);
        }
        let peer_sid = token_user_sid(token);
        unsafe { CloseHandle(token) };
        unsafe { CloseHandle(process) };
        let peer_sid = peer_sid?;

        let mut own_token: HANDLE = ptr::null_mut();
        let own_process = unsafe { GetCurrentProcess() };
        if unsafe { OpenProcessToken(own_process, TOKEN_QUERY, &mut own_token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let own_sid = token_user_sid(own_token);
        unsafe { CloseHandle(own_token) };
        let own_sid = own_sid?;
        Ok(unsafe { EqualSid(peer_sid.as_ptr() as _, own_sid.as_ptr() as _) } != 0)
    }

    fn token_user_sid(token: HANDLE) -> io::Result<Vec<u8>> {
        let mut needed = 0u32;
        unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buffer: Vec<usize> = vec![0; words.max(1)];
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let token_user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
        let sid = token_user.User.Sid;
        let length = unsafe { GetLengthSid(sid) } as usize;
        if length == 0 || sid.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { std::slice::from_raw_parts(sid as *const u8, length) }.to_vec())
    }
}

#[cfg(any(unix, windows))]
pub use imp::{LocalListener, LocalStream};

#[cfg(not(any(unix, windows)))]
compile_error!("clevis-platform::local supports Unix and Windows targets only");

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_endpoint(tag: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!(
                "clevis-platform-local-{tag}-{}-{unique}-{nanos}",
                std::process::id()
            ))
            .join("endpoint.sock")
    }

    #[test]
    fn roundtrips_and_reports_same_user_peer() {
        let path = unique_endpoint("roundtrip");
        let listener = LocalListener::bind(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || {
            let mut stream = LocalStream::connect(&client_path).unwrap();
            stream.write_all(b"ping").unwrap();
            let mut reply = [0u8; 4];
            stream.read_exact(&mut reply).unwrap();
            assert_eq!(&reply, b"pong");
        });
        let mut server = listener.accept().unwrap();
        let credentials = server.peer_credentials().unwrap();
        assert_eq!(credentials.pid, Some(std::process::id()));
        assert!(credentials.same_user, "peer should be the same user");
        let mut request = [0u8; 4];
        server.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"ping");
        server.write_all(b"pong").unwrap();
        client.join().unwrap();
    }

    #[test]
    fn cloned_writer_completes_while_original_reader_is_pending() {
        let path = unique_endpoint("pending-read");
        let listener = LocalListener::bind(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || {
            let mut stream = LocalStream::connect(&client_path).unwrap();
            let mut reply = [0u8; 4];
            stream.read_exact(&mut reply).unwrap();
            assert_eq!(&reply, b"pong");
            stream.write_all(b"ping").unwrap();
        });
        let mut reader = listener.accept().unwrap();
        let mut writer = reader.try_clone().unwrap();
        let reader_thread = std::thread::spawn(move || {
            let mut request = [0u8; 4];
            reader.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"ping");
        });
        // Let the reader thread enter its blocking ReadFile first; the write
        // through the cloned handle must still complete on duplex named pipes.
        std::thread::sleep(std::time::Duration::from_millis(50));
        writer.write_all(b"pong").unwrap();
        reader_thread.join().unwrap();
        client.join().unwrap();
    }

    #[test]
    fn shutdown_unblocks_pending_read() {
        let path = unique_endpoint("shutdown-read");
        let listener = LocalListener::bind(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || {
            let _stream = LocalStream::connect(&client_path).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1000));
        });
        let mut server = listener.accept().unwrap();
        let control = server.try_clone().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 1];
            let result = server.read(&mut buf);
            let _ = tx.send(result);
        });
        // Let the reader enter its blocking ReadFile/read first.
        std::thread::sleep(std::time::Duration::from_millis(50));
        control.shutdown().unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(2))
            .expect("shutdown must wake a blocked read")
            .unwrap_or(0);
        reader.join().unwrap();
        client.join().unwrap();
        listener.close();
    }

    #[test]
    fn close_unblocks_accept_and_allows_rebind() {
        let path = unique_endpoint("close-rebind");
        let listener = std::sync::Arc::new(LocalListener::bind(&path).unwrap());
        let accept_listener = listener.clone();
        let accept_thread = std::thread::spawn(move || accept_listener.accept());
        std::thread::sleep(std::time::Duration::from_millis(50));
        listener.close();
        let result = accept_thread.join().unwrap();
        assert_eq!(
            result.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::Interrupted),
            "closed listener must wake accept"
        );
        drop(listener);

        // The same endpoint must be bindable again after close + drop.
        let listener = LocalListener::bind(&path).unwrap();
        let client_path = path.clone();
        let client = std::thread::spawn(move || {
            let mut stream = LocalStream::connect(&client_path).unwrap();
            stream.write_all(b"ping").unwrap();
        });
        let mut server = listener.accept().unwrap();
        let mut request = [0u8; 4];
        server.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"ping");
        client.join().unwrap();
        listener.close();
    }

    #[test]
    fn accepts_sequential_clients() {
        let path = unique_endpoint("sequential");
        let listener = LocalListener::bind(&path).unwrap();
        for payload in [b"one!", b"two!"] {
            let client_path = path.clone();
            let client = std::thread::spawn(move || {
                let mut stream = LocalStream::connect(&client_path).unwrap();
                stream.write_all(payload).unwrap();
            });
            let mut server = listener.accept().unwrap();
            let mut request = [0u8; 4];
            server.read_exact(&mut request).unwrap();
            assert_eq!(&request, payload);
            client.join().unwrap();
        }
        listener.close();
    }
}
