//! Windows loopback wake-up experiments: raw 64-byte ping-pong between two
//! threads with different ways of waiting for data, to see which ones cut
//! the round trip. Not OPC UA: just the socket and scheduler cost.
//!
//! `cargo run --release --example win_wakeup` (prints nothing useful
//! elsewhere than Windows).

fn main() {
    #[cfg(windows)]
    imp::main();
    #[cfg(not(windows))]
    println!("win_wakeup: Windows only");
}

#[cfg(windows)]
mod imp {
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::os::windows::io::{AsRawSocket, FromRawSocket};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Networking::WinSock as ws;
    use windows_sys::Win32::System::Threading as th;
    use windows_sys::Win32::System::IO as wio;

    const MSG: usize = 64;

    #[derive(Clone, Copy, Debug)]
    enum Wait {
        /// Blocking `recv` (what std `read` does).
        Block,
        /// `WSAPoll(-1)` then `recv`.
        PollBlock,
        /// Spin on `WSAPoll(0)` + `recv` for this many µs, then block.
        Spin(u64),
        /// Non-blocking socket (FIONBIO): spin on `recv` for this many µs,
        /// then `WSAPoll(-1)`.
        SpinNb(u64),
        /// Blocking socket: spin on `ioctlsocket(FIONREAD)` for this many
        /// µs, then blocking `recv`.
        SpinIoctl(u64),
        /// Blocking socket switched to non-blocking for each wait (two
        /// FIONBIO calls per message), spin on `recv`, then `WSAPoll(-1)`.
        SpinNbToggle(u64),
        /// Overlapped `WSARecv` + `GetQueuedCompletionStatus(INFINITE)`.
        Iocp,
    }

    #[derive(Clone, Copy, Default)]
    struct Opts {
        fast_path: bool,
        priority: i32,
        same_core: bool,
    }

    struct Side {
        s: TcpStream,
        wait: Wait,
        port: windows_sys::Win32::Foundation::HANDLE,
        fallbacks: u64,
    }

    fn sock(s: &TcpStream) -> ws::SOCKET {
        s.as_raw_socket() as ws::SOCKET
    }

    fn poll(s: ws::SOCKET, ms: i32) -> bool {
        let mut fd = ws::WSAPOLLFD { fd: s, events: ws::POLLRDNORM, revents: 0 };
        unsafe { ws::WSAPoll(&mut fd, 1, ms) > 0 }
    }

    fn raw_recv(s: ws::SOCKET, buf: &mut [u8]) -> i32 {
        unsafe { ws::recv(s, buf.as_mut_ptr(), buf.len() as i32, 0) }
    }

    fn would_block() -> bool {
        unsafe { ws::WSAGetLastError() == ws::WSAEWOULDBLOCK }
    }

    impl Side {
        fn new(s: TcpStream, wait: Wait) -> Side {
            s.set_nodelay(true).unwrap();
            let mut port = std::ptr::null_mut();
            match wait {
                Wait::SpinNb(_) => {
                    let mut one = 1u32;
                    unsafe { ws::ioctlsocket(sock(&s), ws::FIONBIO, &mut one) };
                }
                Wait::Iocp => {
                    port = unsafe { wio::CreateIoCompletionPort(sock(&s) as _, std::ptr::null_mut(), 0, 1) };
                    assert!(!port.is_null(), "CreateIoCompletionPort failed");
                }
                _ => {}
            }
            Side { s, wait, port, fallbacks: 0 }
        }

        fn send(&mut self, buf: &[u8]) {
            let mut at = 0;
            while at < buf.len() {
                let n = unsafe { ws::send(sock(&self.s), buf[at..].as_ptr(), (buf.len() - at) as i32, 0) };
                if n > 0 {
                    at += n as usize;
                } else if !would_block() {
                    panic!("send failed");
                }
            }
        }

        /// Receives exactly `buf.len()` bytes; false on end of stream.
        fn recv(&mut self, buf: &mut [u8]) -> bool {
            let s = sock(&self.s);
            let mut at = 0;
            while at < buf.len() {
                let n = match self.wait {
                    Wait::Block => match self.s.read(&mut buf[at..]) {
                        Ok(n) => n as i32,
                        Err(_) => 0,
                    },
                    Wait::PollBlock => {
                        poll(s, -1);
                        raw_recv(s, &mut buf[at..])
                    }
                    Wait::Spin(us) => {
                        let end = Instant::now() + Duration::from_micros(us);
                        loop {
                            if poll(s, 0) {
                                break;
                            }
                            if Instant::now() >= end {
                                self.fallbacks += 1;
                                break;
                            }
                            std::hint::spin_loop();
                        }
                        raw_recv(s, &mut buf[at..])
                    }
                    Wait::SpinNb(us) => {
                        let end = Instant::now() + Duration::from_micros(us);
                        loop {
                            let n = raw_recv(s, &mut buf[at..]);
                            if n >= 0 || !would_block() {
                                break n;
                            }
                            if Instant::now() >= end {
                                self.fallbacks += 1;
                                poll(s, -1);
                                break raw_recv(s, &mut buf[at..]);
                            }
                            std::hint::spin_loop();
                        }
                    }
                    Wait::SpinIoctl(us) => {
                        let end = Instant::now() + Duration::from_micros(us);
                        let mut avail = 0u32;
                        loop {
                            unsafe { ws::ioctlsocket(s, ws::FIONREAD, &mut avail) };
                            if avail > 0 {
                                break;
                            }
                            if Instant::now() >= end {
                                self.fallbacks += 1;
                                break;
                            }
                            std::hint::spin_loop();
                        }
                        raw_recv(s, &mut buf[at..])
                    }
                    Wait::SpinNbToggle(us) => {
                        let mut on = 1u32;
                        unsafe { ws::ioctlsocket(s, ws::FIONBIO, &mut on) };
                        let end = Instant::now() + Duration::from_micros(us);
                        let n = loop {
                            let n = raw_recv(s, &mut buf[at..]);
                            if n >= 0 || !would_block() {
                                break n;
                            }
                            if Instant::now() >= end {
                                self.fallbacks += 1;
                                poll(s, -1);
                                break raw_recv(s, &mut buf[at..]);
                            }
                            std::hint::spin_loop();
                        };
                        let mut off = 0u32;
                        unsafe { ws::ioctlsocket(s, ws::FIONBIO, &mut off) };
                        n
                    }
                    Wait::Iocp => {
                        let mut ov: wio::OVERLAPPED = unsafe { std::mem::zeroed() };
                        let wb = ws::WSABUF { len: (buf.len() - at) as u32, buf: buf[at..].as_mut_ptr() };
                        let mut flags = 0u32;
                        let r = unsafe { ws::WSARecv(s, &wb, 1, std::ptr::null_mut(), &mut flags, &mut ov, None) };
                        if r != 0 && unsafe { ws::WSAGetLastError() } != ws::WSA_IO_PENDING {
                            return false;
                        }
                        let mut bytes = 0u32;
                        let mut key = 0usize;
                        let mut pov = std::ptr::null_mut();
                        let ok = unsafe {
                            wio::GetQueuedCompletionStatus(self.port, &mut bytes, &mut key, &mut pov, u32::MAX)
                        };
                        if ok == 0 {
                            return false;
                        }
                        bytes as i32
                    }
                };
                if n <= 0 {
                    return false;
                }
                at += n as usize;
            }
            true
        }
    }

    fn thread_setup(o: Opts) {
        unsafe {
            if o.priority != 0 {
                th::SetThreadPriority(th::GetCurrentThread(), o.priority);
            }
            if o.same_core {
                th::SetThreadAffinityMask(th::GetCurrentThread(), 1);
            }
        }
    }

    fn fast_path(s: ws::SOCKET) {
        let mut on = 1u32;
        let mut ret = 0u32;
        let r = unsafe {
            ws::WSAIoctl(
                s,
                ws::SIO_LOOPBACK_FAST_PATH,
                (&mut on as *mut u32).cast(),
                4,
                std::ptr::null_mut(),
                0,
                &mut ret,
                std::ptr::null_mut(),
                None,
            )
        };
        if r != 0 {
            println!("  (SIO_LOOPBACK_FAST_PATH refused: {})", unsafe { ws::WSAGetLastError() });
        }
    }

    fn loopback_addr(port: u16) -> ws::SOCKADDR_IN {
        let mut a: ws::SOCKADDR_IN = unsafe { std::mem::zeroed() };
        a.sin_family = ws::AF_INET;
        a.sin_port = port.to_be();
        a.sin_addr.S_un.S_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        a
    }

    fn new_socket(fp: bool) -> ws::SOCKET {
        let s = unsafe {
            ws::WSASocketW(
                ws::AF_INET as i32,
                ws::SOCK_STREAM,
                ws::IPPROTO_TCP,
                std::ptr::null(),
                0,
                ws::WSA_FLAG_OVERLAPPED,
            )
        };
        assert!(s != ws::INVALID_SOCKET);
        if fp {
            fast_path(s);
        }
        s
    }

    /// A connected pair (client, server) on loopback.
    fn pair(fp: bool) -> (TcpStream, TcpStream) {
        let ls = new_socket(fp);
        let a = loopback_addr(0);
        unsafe {
            assert_eq!(ws::bind(ls, (&a as *const ws::SOCKADDR_IN).cast(), std::mem::size_of_val(&a) as i32), 0);
            assert_eq!(ws::listen(ls, 1), 0);
        }
        let listener = unsafe { TcpListener::from_raw_socket(ls as _) };
        let port = listener.local_addr().unwrap().port();
        let cs = new_socket(fp);
        let a = loopback_addr(port);
        unsafe {
            assert_eq!(ws::connect(cs, (&a as *const ws::SOCKADDR_IN).cast(), std::mem::size_of_val(&a) as i32), 0);
        }
        let client = unsafe { TcpStream::from_raw_socket(cs as _) };
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    fn pct(v: &[u64], p: f64) -> f64 {
        v[((v.len() - 1) as f64 * p) as usize] as f64 / 1000.0
    }

    fn run(label: &str, server_wait: Wait, client_wait: Wait, o: Opts) {
        let (c, s) = pair(o.fast_path);
        let n = 20_000usize;
        let warm = 2_000usize;
        let srv = std::thread::spawn(move || {
            thread_setup(o);
            let mut side = Side::new(s, server_wait);
            let mut b = [0u8; MSG];
            while side.recv(&mut b) {
                side.send(&b);
            }
            side.fallbacks
        });
        thread_setup(o);
        let mut side = Side::new(c, client_wait);
        let mut b = [7u8; MSG];
        let mut v = Vec::with_capacity(n);
        for i in 0..warm + n {
            let t = Instant::now();
            side.send(&b);
            assert!(side.recv(&mut b));
            if i >= warm {
                v.push(t.elapsed().as_nanos() as u64);
            }
        }
        let cfb = side.fallbacks;
        drop(side);
        let sfb = srv.join().unwrap();
        v.sort_unstable();
        println!(
            "{label:<52} p50 {:>6.1} us  p99 {:>6.1} us  spin misses srv {:>5} cli {:>5}",
            pct(&v, 0.5),
            pct(&v, 0.99),
            sfb,
            cfb
        );
    }

    fn costs() {
        let (c, _s) = pair(false);
        let n = 200_000;
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(Instant::now());
        }
        println!("cost  Instant::now (QPC)                 {:>6.1} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(poll(sock(&c), 0));
        }
        println!("cost  WSAPoll(0), no data                {:>6.1} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let mut one = 1u32;
        unsafe { ws::ioctlsocket(sock(&c), ws::FIONBIO, &mut one) };
        let mut b = [0u8; 8];
        let t = Instant::now();
        for _ in 0..n {
            std::hint::black_box(raw_recv(sock(&c), &mut b));
        }
        println!("cost  non-blocking recv, WSAEWOULDBLOCK  {:>6.1} ns", t.elapsed().as_nanos() as f64 / n as f64);
        let mut avail = 0u32;
        let t = Instant::now();
        for _ in 0..n {
            unsafe { ws::ioctlsocket(sock(&c), ws::FIONREAD, &mut avail) };
        }
        println!("cost  ioctlsocket(FIONREAD)              {:>6.1} ns", t.elapsed().as_nanos() as f64 / n as f64);
    }

    pub fn main() {
        // Initialises Winsock (std does WSAStartup on first use).
        drop(TcpListener::bind("127.0.0.1:0").unwrap());
        println!("cores: {}", std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0));
        costs();
        let d = Opts::default();
        let hi = Opts { priority: th::THREAD_PRIORITY_HIGHEST, ..d };
        let tc = Opts { priority: th::THREAD_PRIORITY_TIME_CRITICAL, ..d };
        let fp = Opts { fast_path: true, ..d };
        let one = Opts { same_core: true, ..d };
        use Wait::*;
        run("block / block", Block, Block, d);
        run("block / block, loopback fast path", Block, Block, fp);
        run("block / block, priority HIGHEST", Block, Block, hi);
        run("block / block, priority TIME_CRITICAL", Block, Block, tc);
        run("block / block, both threads on core 0", Block, Block, one);
        run("WSAPoll(-1) / WSAPoll(-1)", PollBlock, PollBlock, d);
        run("IOCP server / block client", Iocp, Block, d);
        run("IOCP / IOCP", Iocp, Iocp, d);
        for us in [10, 20, 50, 100] {
            run(&format!("server spin {us} us / client block"), Spin(us), Block, d);
        }
        for us in [10, 20, 50, 100] {
            run(&format!("server spin-nb {us} us / client block"), SpinNb(us), Block, d);
        }
        for us in [20, 50] {
            run(&format!("server spin-ioctl {us} us / client block"), SpinIoctl(us), Block, d);
            run(&format!("server spin-nb-toggle {us} us / client block"), SpinNbToggle(us), Block, d);
        }
        run("both spin 50 us", Spin(50), Spin(50), d);
        run("both spin-ioctl 50 us", SpinIoctl(50), SpinIoctl(50), d);
        run("both spin-nb-toggle 50 us", SpinNbToggle(50), SpinNbToggle(50), d);
        run("both spin-nb 50 us", SpinNb(50), SpinNb(50), d);
        run("both spin 200 us", Spin(200), Spin(200), d);
        run("both spin-nb 200 us", SpinNb(200), SpinNb(200), d);
        run("both spin-nb 200 us, loopback fast path", SpinNb(200), SpinNb(200), fp);
    }
}
