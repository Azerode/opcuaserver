//! The whole opc.tcp server path on untrusted bytes: one in-process server on
//! a loopback socket, one connection per input. The input is sent as is (HEL,
//! OPN, MSG chunks...), then the connection is half-closed and the answer
//! drained. A panic in any server thread aborts the process (libFuzzer's
//! panic hook), so it is reported as a crash. Seeds in `seeds/server`: a
//! recorded client session (SecurityPolicy None), see docs/quality.md.
#![no_main]

#[path = "common.rs"]
mod common;

use libfuzzer_sys::fuzz_target;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

fuzz_target!(|data: &[u8]| {
    let Ok(mut s) = TcpStream::connect(common::server()) else { return };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = s.write_all(data);
    let _ = s.shutdown(Shutdown::Write);
    let mut buf = [0u8; 65536];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 {
            break;
        }
    }
});
