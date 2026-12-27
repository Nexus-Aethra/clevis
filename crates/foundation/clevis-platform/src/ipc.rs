//! Control-plane IPC transport.
//!
//! Unix uses a filesystem Unix-domain socket with `0600` permissions. Windows
//! uses a loopback-only TCP listener whose dynamically assigned port is
//! published in a private `<socket>.port` sidecar file and authenticated with a
//! token in `<socket>.token`. The byte-stream framing (8-byte big-endian length
//! followed by the payload) is identical on both platforms.
//!
//! Named pipes are the intended long-term Windows transport (see the Windows
//! compatibility plan); keeping this module as the single entry point lets the
//! transport be replaced without touching host/CLI/UI protocol code.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::fs::ensure_private_dir;
#[cfg(unix)]
use crate::fs::restrict_file;
#[cfg(windows)]
use crate::fs::write_private_file;

/// Path of the sidecar file storing the token for a control endpoint.
pub fn token_path(endpoint: &Path) -> PathBuf {
    let mut os = endpoint.as_os_str().to_os_string();
    os.push(".token");
    PathBuf::from(os)
}

#[cfg(windows)]
fn port_path(endpoint: &Path) -> PathBuf {
    let mut os = endpoint.as_os_str().to_os_string();
    os.push(".port");
    PathBuf::from(os)
}

pub enum ControlListener {
    #[cfg(unix)]
    Unix {
        listener: std::os::unix::net::UnixListener,
        path: PathBuf,
    },
    #[cfg(windows)]
    Tcp {
        listener: std::net::TcpListener,
        port: u16,
        port_file: PathBuf,
    },
}

impl ControlListener {
    /// Bind the control endpoint, creating its parent directory with private
    /// permissions and cleaning up stale socket/port files.
    pub fn bind(endpoint: &Path) -> io::Result<Self> {
        if let Some(parent) = endpoint.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir(parent)?;
            }
        }
        #[cfg(unix)]
        {
            if endpoint.exists() {
                fs::remove_file(endpoint)?;
            }
            let listener = std::os::unix::net::UnixListener::bind(endpoint)?;
            restrict_file(endpoint)?;
            Ok(Self::Unix {
                listener,
                path: endpoint.to_path_buf(),
            })
        }
        #[cfg(windows)]
        {
            let port_file = port_path(endpoint);
            if port_file.is_file() {
                if let Ok(text) = fs::read_to_string(&port_file) {
                    if let Ok(port) = text.trim().parse::<u16>() {
                        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
                        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(250))
                            .is_ok()
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::AddrInUse,
                                format!(
                                    "control endpoint already in use (port {port}): {}",
                                    endpoint.display()
                                ),
                            ));
                        }
                    }
                }
                let _ = fs::remove_file(&port_file);
            }
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            let port = listener.local_addr()?.port();
            write_private_file(&port_file, format!("{port}\n").as_bytes())?;
            Ok(Self::Tcp {
                listener,
                port,
                port_file,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = endpoint;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "control IPC unsupported on this target",
            ))
        }
    }

    /// Block until a client connects, returning a byte-stream connection.
    pub fn accept(&self) -> io::Result<ControlStream> {
        match self {
            #[cfg(unix)]
            Self::Unix { listener, .. } => {
                let (stream, _) = listener.accept()?;
                Ok(ControlStream::Unix(stream))
            }
            #[cfg(windows)]
            Self::Tcp { listener, .. } => {
                let (stream, _) = listener.accept()?;
                if !stream.peer_addr()?.ip().is_loopback() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "control connection is not from loopback",
                    ));
                }
                Ok(ControlStream::Tcp(stream))
            }
        }
    }

    /// Toggle non-blocking mode on the underlying listener. Used by hosts that
    /// poll `accept` so a signal/stop flag can break the loop promptly.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix { listener, .. } => listener.set_nonblocking(nonblocking),
            #[cfg(windows)]
            Self::Tcp { listener, .. } => listener.set_nonblocking(nonblocking),
        }
    }

    /// Human-readable endpoint description for startup logs.
    pub fn display_endpoint(&self, endpoint: &Path) -> String {
        match self {
            #[cfg(unix)]
            Self::Unix { .. } => endpoint.display().to_string(),
            #[cfg(windows)]
            Self::Tcp { port, .. } => {
                format!("{} (loopback tcp 127.0.0.1:{port})", endpoint.display())
            }
        }
    }
}

impl Drop for ControlListener {
    fn drop(&mut self) {
        match self {
            #[cfg(unix)]
            Self::Unix { path, .. } => {
                let _ = fs::remove_file(path);
            }
            #[cfg(windows)]
            Self::Tcp {
                port, port_file, ..
            } => {
                if let Ok(text) = fs::read_to_string(&*port_file) {
                    if text.trim() == port.to_string() {
                        let _ = fs::remove_file(&*port_file);
                    }
                }
            }
        }
    }
}

pub enum ControlStream {
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
    #[cfg(windows)]
    Tcp(std::net::TcpStream),
}

impl ControlStream {
    /// Connect to a host control endpoint.
    pub fn connect(endpoint: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            std::os::unix::net::UnixStream::connect(endpoint).map(Self::Unix)
        }
        #[cfg(windows)]
        {
            let port_file = port_path(endpoint);
            let text = fs::read_to_string(&port_file).map_err(|error| match error.kind() {
                io::ErrorKind::NotFound => io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "control endpoint {} is not running (missing {})",
                        endpoint.display(),
                        port_file.display()
                    ),
                ),
                _ => error,
            })?;
            let port: u16 = text.trim().parse().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid control port file {}", port_file.display()),
                )
            })?;
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let stream = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
            if !stream.peer_addr()?.ip().is_loopback() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "control endpoint resolved to a non-loopback address",
                ));
            }
            Ok(Self::Tcp(stream))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = endpoint;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "control IPC unsupported on this target",
            ))
        }
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_read_timeout(timeout),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.set_read_timeout(timeout),
        }
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_write_timeout(timeout),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.set_write_timeout(timeout),
        }
    }

    /// Toggle non-blocking mode on the accepted connection.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.set_nonblocking(nonblocking),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.set_nonblocking(nonblocking),
        }
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.try_clone().map(Self::Unix),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.try_clone().map(Self::Tcp),
        }
    }

    /// Verify that the peer belongs to the same user.
    ///
    /// Unix uses `SO_PEERCRED`. On Windows the loopback TCP transport cannot
    /// query the peer's user token; it verifies the loopback address and relies
    /// on the control token for authentication. The named-pipe transport will
    /// restore the same-user check using the client PID and token SID.
    pub fn peer_is_same_user(&self) -> bool {
        #[cfg(unix)]
        {
            let Self::Unix(stream) = self;
            use std::os::unix::io::AsRawFd;
            let fd = stream.as_raw_fd();
            let mut cred: libc::ucred = libc::ucred {
                pid: 0,
                uid: 0,
                gid: 0,
            };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let status = unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&mut cred as *mut libc::ucred).cast(),
                    &mut len,
                )
            };
            if status != 0 {
                return false;
            }
            cred.uid == unsafe { libc::geteuid() }
        }
        #[cfg(windows)]
        {
            let Self::Tcp(stream) = self;
            stream
                .peer_addr()
                .map(|addr| addr.ip().is_loopback())
                .unwrap_or(false)
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }
}

impl Read for ControlStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.read(buf),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.read(buf),
        }
    }
}

impl Write for ControlStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.write(buf),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(stream) => stream.flush(),
            #[cfg(windows)]
            Self::Tcp(stream) => stream.flush(),
        }
    }
}
