//! Socket helpers for the latency-sensitive receive path.
//!
//! Unix use `recv(MSG_DONTWAIT)`, and `ppoll` on Linux (`poll` on macOS and
//! the BSDs, which have no `ppoll`); Windows has
//! its own implementation below with the same contract, so the Unix code is
//! untouched by the Windows port.

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix {
    use std::io;
    use std::net::TcpStream;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    /// Non-blocking receive into `buf`: `Ok(None)` when no data is waiting.
    #[inline]
    pub fn try_recv(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
        recv_flags(stream, buf, libc::MSG_DONTWAIT)
    }

    /// Like [`try_recv`] but leaves the data in the socket.
    #[inline]
    pub fn try_peek(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
        recv_flags(stream, buf, libc::MSG_DONTWAIT | libc::MSG_PEEK)
    }

    /// Receive after [`wait_readable`] said the socket is readable: the
    /// same call as [`try_recv`] here.
    #[inline(always)]
    pub fn recv_ready(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
        try_recv(stream, buf)
    }

    #[inline]
    fn recv_flags(stream: &TcpStream, buf: &mut [u8], flags: libc::c_int) -> io::Result<Option<usize>> {
        loop {
            // SAFETY: `buf` is valid for `buf.len()` writable bytes.
            let n = unsafe { libc::recv(stream.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), flags) };
            if n >= 0 {
                return Ok(Some(n as usize));
            }
            let e = io::Error::last_os_error();
            match e.kind() {
                io::ErrorKind::WouldBlock => return Ok(None),
                io::ErrorKind::Interrupted => continue,
                _ => return Err(e),
            }
        }
    }

    /// Asks the kernel to busy-poll the NIC queue of this socket (SO_BUSY_POLL).
    /// Only real network devices with NAPI benefit; raising it above
    /// `net.core.busy_read` needs CAP_NET_ADMIN, so failure is ignored.
    #[cfg(target_os = "linux")]
    pub fn set_kernel_busy_poll(stream: &TcpStream, spin: Duration) {
        let us = spin.as_micros().min(i32::MAX as u128) as libc::c_int;
        // SAFETY: valid fd and option pointer/length.
        unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_BUSY_POLL,
                (&us as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }

    /// SO_BUSY_POLL is Linux only: nothing to do elsewhere.
    #[cfg(not(target_os = "linux"))]
    pub fn set_kernel_busy_poll(_stream: &TcpStream, _spin: Duration) {}

    /// Waits until the socket is readable or `timeout_ns` elapsed (nanosecond
    /// precision with `ppoll`). Returns true when readable.
    #[cfg(target_os = "linux")]
    pub fn wait_readable(stream: &TcpStream, timeout_ns: u64) -> io::Result<bool> {
        let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ts = libc::timespec {
            tv_sec: (timeout_ns / 1_000_000_000) as libc::time_t,
            tv_nsec: (timeout_ns % 1_000_000_000) as libc::c_long,
        };
        loop {
            // SAFETY: one valid pollfd, valid timespec, no signal mask change.
            let n = unsafe { libc::ppoll(&mut fd, 1, &ts, std::ptr::null()) };
            if n >= 0 {
                return Ok(n > 0);
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    /// Other Unix (macOS, BSD) have no `ppoll`: `poll` counts in
    /// milliseconds, so the timeout is rounded up and a deadline is never
    /// reported early.
    #[cfg(not(target_os = "linux"))]
    pub fn wait_readable(stream: &TcpStream, timeout_ns: u64) -> io::Result<bool> {
        let ms = timeout_ns.div_ceil(1_000_000).min(i32::MAX as u64) as libc::c_int;
        let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        loop {
            // SAFETY: one valid pollfd.
            let n = unsafe { libc::poll(&mut fd, 1, ms) };
            if n >= 0 {
                return Ok(n > 0);
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }

    /// Lets timers of the calling thread fire within `ns` of their deadline
    /// (Linux default: 50 µs). Used by connections that drive subscriptions.
    pub fn set_timer_slack(ns: u64) {
        #[cfg(target_os = "linux")]
        // SAFETY: PR_SET_TIMERSLACK takes an unsigned long and affects only this thread.
        unsafe {
            libc::prctl(libc::PR_SET_TIMERSLACK, ns as libc::c_ulong, 0, 0, 0);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = ns;
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::net::TcpStream;
    use std::os::windows::io::AsRawSocket;
    use std::time::Duration;
    use windows_sys::Win32::Networking::WinSock as ws;

    /// Non-blocking receive into `buf`: `Ok(None)` when no data is waiting.
    /// Winsock has no per-call MSG_DONTWAIT. `ioctlsocket(FIONREAD)` says
    /// whether bytes are waiting (~0.3 µs on the CI runners) without
    /// changing the socket mode, where a zero-timeout `WSAPoll` costs
    /// ~1.1 µs and makes a spinning receiver see the data several µs later
    /// (`examples/win_wakeup.rs`). FIONREAD reports a closed peer as "no
    /// data": the callers spin for a bounded time, then a blocking `recv`
    /// returns the end of stream.
    #[inline]
    pub fn try_recv(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
        if available(stream)? == 0 {
            return Ok(None);
        }
        recv_flags(stream, buf, 0).map(Some)
    }

    /// Like [`try_recv`] but leaves the data in the socket. Used by the
    /// client's unbounded spin: one call in 64 that finds no data also asks
    /// `WSAPoll`, which reports a closed peer or an error as readable, so
    /// the end of stream is still returned (as `Some(0)`).
    #[inline]
    pub fn try_peek(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
        thread_local!(static MISSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        if available(stream)? == 0 {
            let m = MISSES.with(|c| {
                let m = c.get().wrapping_add(1);
                c.set(m);
                m
            });
            if m % 64 != 0 || !poll(stream, 0)? {
                return Ok(None);
            }
        }
        recv_flags(stream, buf, ws::MSG_PEEK).map(Some)
    }

    /// Receive after [`wait_readable`] said the socket is readable (data,
    /// end of stream or error): this blocking-mode `recv` returns at once.
    #[inline]
    pub fn recv_ready(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
        recv_flags(stream, buf, 0).map(Some)
    }

    /// Bytes waiting in the receive buffer.
    #[inline]
    fn available(stream: &TcpStream) -> io::Result<u32> {
        let mut n = 0u32;
        // SAFETY: valid socket and output pointer.
        if unsafe { ws::ioctlsocket(stream.as_raw_socket() as ws::SOCKET, ws::FIONREAD, &mut n) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n)
    }

    /// `recv` on a socket known to be readable.
    #[inline]
    fn recv_flags(stream: &TcpStream, buf: &mut [u8], flags: i32) -> io::Result<usize> {
        let len = buf.len().min(i32::MAX as usize) as i32;
        // SAFETY: `buf` is valid for `len` writable bytes; the socket is
        // readable (or closed), so this blocking-mode recv returns at once.
        let n = unsafe { ws::recv(stream.as_raw_socket() as ws::SOCKET, buf.as_mut_ptr(), len, flags) };
        if n >= 0 {
            return Ok(n as usize);
        }
        Err(io::Error::last_os_error())
    }

    /// `WSAPoll` for input on one socket, `timeout_ms` (0: just check).
    fn poll(stream: &TcpStream, timeout_ms: i32) -> io::Result<bool> {
        let mut fd = ws::WSAPOLLFD { fd: stream.as_raw_socket() as ws::SOCKET, events: ws::POLLRDNORM, revents: 0 };
        // SAFETY: one valid WSAPOLLFD.
        let n = unsafe { ws::WSAPoll(&mut fd, 1, timeout_ms) };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n > 0)
    }

    /// SO_BUSY_POLL does not exist on Windows: nothing to do.
    pub fn set_kernel_busy_poll(_stream: &TcpStream, _spin: Duration) {}

    /// Waits until the socket is readable or `timeout_ns` elapsed. `WSAPoll`
    /// counts in milliseconds: the timeout is rounded up so a deadline is
    /// never reported early.
    pub fn wait_readable(stream: &TcpStream, timeout_ns: u64) -> io::Result<bool> {
        let ms = timeout_ns.div_ceil(1_000_000).min(i32::MAX as u64) as i32;
        poll(stream, ms)
    }

    /// Windows has no per-thread timer slack. The closest knob is the
    /// system timer resolution (15.6 ms by default): ask for 1 ms once, the
    /// first time a connection drives subscription timers.
    pub fn set_timer_slack(_ns: u64) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        // SAFETY: plain winmm call, balanced implicitly at process exit.
        ONCE.call_once(|| unsafe {
            windows_sys::Win32::Media::timeBeginPeriod(1);
        });
    }
}
