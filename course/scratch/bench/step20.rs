//! Benchmark of step 20: the receive path, for your crate (`miniua`) and for
//! fastua: what a non-blocking receive and a zero wait cost, and a loopback
//! ping-pong between two threads that wait in three ways (a blocking
//! `read`, `wait_readable` then `recv_ready`, or spinning on `try_recv`).
//! `cargo course scratch bench 20`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Instant;

fn pair() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (b, _) = l.accept().unwrap();
    a.set_nodelay(true).unwrap();
    b.set_nodelay(true).unwrap();
    (a, b)
}

const MSG: usize = 64;

/// Median round trip in microseconds of `n` pings when both ends receive
/// with `recv`.
fn ping_pong(n: usize, recv: fn(&TcpStream, &mut [u8]) -> usize) -> f64 {
    let (mut a, b) = pair();
    let echo = std::thread::spawn(move || {
        let mut b = b;
        let mut buf = [0u8; MSG];
        for _ in 0..n + 100 {
            let mut got = 0;
            while got < MSG {
                got += recv(&b, &mut buf[got..]);
            }
            b.write_all(&buf).unwrap();
        }
    });
    let mut buf = [0u8; MSG];
    let mut times = Vec::with_capacity(n);
    for i in 0..n + 100 {
        let t = Instant::now();
        a.write_all(&buf).unwrap();
        let mut got = 0;
        while got < MSG {
            got += recv(&a, &mut buf[got..]);
        }
        if i >= 100 {
            times.push(t.elapsed().as_nanos() as f64 / 1000.0);
        }
    }
    echo.join().unwrap();
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::net;
        let (_a, b) = pair();
        let mut buf = [0u8; 64];
        let try_recv = ns_per_op(200_000, || {
            black_box(net::try_recv(&b, &mut buf).unwrap());
        });
        let wait0 = ns_per_op(200_000, || {
            black_box(net::wait_readable(&b, 0).unwrap());
        });
        fn blocking(s: &TcpStream, buf: &mut [u8]) -> usize {
            let mut s = s;
            s.read(buf).unwrap()
        }
        fn waiting(s: &TcpStream, buf: &mut [u8]) -> usize {
            loop {
                if net::wait_readable(s, 1_000_000_000).unwrap() {
                    if let Some(n) = net::recv_ready(s, buf).unwrap() {
                        return n;
                    }
                }
            }
        }
        fn spinning(s: &TcpStream, buf: &mut [u8]) -> usize {
            loop {
                if let Some(n) = net::try_recv(s, buf).unwrap() {
                    return n;
                }
                std::hint::spin_loop();
            }
        }
        [try_recv, wait0, ping_pong(5000, blocking), ping_pong(5000, waiting), ping_pong(20_000, spinning)]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("try_recv() with no data", "ns"),
        ("wait_readable(0)", "ns"),
        ("ping-pong p50: blocking read", "us"),
        ("ping-pong p50: wait_readable + recv_ready", "us"),
        ("ping-pong p50: both spin on try_recv", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 20: the receive path", &rows);
    println!(
        "\nThe ping-pong lines move 10-30 % from run to run: the scheduler decides when a sleeping thread runs again."
    );
}
