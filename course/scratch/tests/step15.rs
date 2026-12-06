//! Step 15: values without locks: seqlock cells.

use miniua::types::*;
use miniua::value::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const T0: i64 = 133_000_000_000_000_000;

#[test]
fn a_new_cell_is_uncertain_initial_value() {
    let c = ValueCell::new(builtin::DOUBLE, T0);
    assert_eq!(c.kind(), builtin::DOUBLE);
    let s = c.read();
    assert_eq!(
        s,
        Sample { value: Variant::Double(0.0), status: status::UNCERTAIN_INITIAL_VALUE, source_ts: T0, server_ts: T0 }
    );
    let s = ValueCell::new(builtin::STRING, T0).read();
    assert_eq!(s.value, Variant::string(""));
    assert_eq!(ValueCell::new(builtin::BYTESTRING, T0).read().value, Variant::ByteString(Some(Box::new([]))));
    assert_eq!(ValueCell::new(builtin::GUID, T0).read().value, Variant::Guid([0; 16]));
}

#[test]
fn every_inline_kind_round_trips() {
    use builtin::*;
    let values = [
        (BOOLEAN, Variant::Boolean(true), 1),
        (SBYTE, Variant::SByte(-5), 1),
        (BYTE, Variant::Byte(250), 1),
        (INT16, Variant::Int16(-30000), 2),
        (UINT16, Variant::UInt16(65000), 2),
        (INT32, Variant::Int32(-7), 4),
        (UINT32, Variant::UInt32(u32::MAX), 4),
        (FLOAT, Variant::Float(-1.25), 4),
        (INT64, Variant::Int64(i64::MIN), 8),
        (UINT64, Variant::UInt64(u64::MAX), 8),
        (DOUBLE, Variant::Double(f64::MAX), 8),
        (DATETIME, Variant::DateTime(T0), 8),
    ];
    for (kind, v, size) in values {
        let c = ValueCell::new(kind, T0);
        assert_eq!(c.inline_size(), size, "kind {kind}");
        c.write(&v, status::GOOD, T0 + 1, T0 + 2);
        assert_eq!(c.read(), Sample { value: v.clone(), status: 0, source_ts: T0 + 1, server_ts: T0 + 2 });
        let r = c.raw();
        assert_eq!((r.status, r.source_ts, r.server_ts), (0, T0 + 1, T0 + 2));
        assert_eq!(c.to_data_value().value, Some(v));
    }
    for kind in [STRING, BYTESTRING, GUID] {
        assert_eq!(ValueCell::new(kind, T0).inline_size(), 0);
    }
}

#[test]
fn variable_length_values() {
    let c = ValueCell::new(builtin::STRING, T0);
    let v0 = c.version();
    c.write(&Variant::string("hello"), status::GOOD, T0 + 1, T0 + 1);
    assert_eq!(c.read().value, Variant::string("hello"));
    assert_ne!(c.version(), v0, "a String write changes the version too");
    c.write(&Variant::String(None), status::GOOD, T0 + 2, T0 + 2);
    assert_eq!(c.read().value, Variant::String(None));
    let b = ValueCell::new(builtin::BYTESTRING, T0);
    b.write(&Variant::ByteString(Some(vec![1, 2, 3].into())), 0, T0, T0);
    assert_eq!(b.read().value, Variant::ByteString(Some(vec![1, 2, 3].into())));
    let mut out = [0u8; ENCODED_MAX];
    assert_eq!(c.encode(true, true, &mut out), None, "variable-length values are read, not encoded");
}

#[test]
fn the_version_moves_on_every_write_and_is_even_at_rest() {
    let c = ValueCell::new(builtin::INT32, T0);
    let mut last = c.version();
    assert_eq!(last % 2, 0);
    for i in 0..10 {
        c.write(&Variant::Int32(i), 0, T0, T0);
        let v = c.version();
        assert_ne!(v, last);
        assert_eq!(v % 2, 0, "an odd version means a write in progress");
        assert_eq!(c.version_relaxed(), v);
        assert_eq!(c.raw().seq, v);
        last = v;
    }
}

#[test]
fn encode_writes_a_data_value() {
    let c = ValueCell::new(builtin::DOUBLE, T0);
    c.write(&Variant::Double(21.5), status::GOOD, 100, 200);
    let mut out = [0u8; ENCODED_MAX];
    let n = c.encode(true, true, &mut out).unwrap();
    let mut want = vec![0x0D, builtin::DOUBLE];
    want.extend(21.5f64.to_le_bytes());
    want.extend(100i64.to_le_bytes());
    want.extend(200i64.to_le_bytes());
    assert_eq!(&out[..n], &want[..]);
    // The same bytes as the general encoder.
    let mut buf = Vec::new();
    miniua::codec::Writer::new(&mut buf).data_value(&DataValue {
        value: Some(Variant::Double(21.5)),
        source_timestamp: Some(100),
        server_timestamp: Some(200),
        ..Default::default()
    });
    assert_eq!(&out[..n], &buf[..]);

    // A bad status is sent; timestamps only when asked.
    let c = ValueCell::new(builtin::INT16, T0);
    c.write(&Variant::Int16(-2), status::BAD_NOT_READABLE, 100, 200);
    let n = c.encode(false, false, &mut out).unwrap();
    let mut want = vec![0x03, builtin::INT16, 0xFE, 0xFF];
    want.extend(status::BAD_NOT_READABLE.to_le_bytes());
    assert_eq!(&out[..n], &want[..]);
    let n = c.encode(false, true, &mut out).unwrap();
    assert_eq!((out[0], n), (0x0B, 2 + 2 + 4 + 8));
}

#[test]
fn encode_raw_is_branch_free_arithmetic() {
    let mut out = [0u8; ENCODED_MAX];
    let n = encode_raw(builtin::BOOLEAN, 1, 1, status::GOOD, 5, 6, true, false, &mut out);
    assert_eq!(&out[..n], &[0x05, 1, 1, 5, 0, 0, 0, 0, 0, 0, 0]);
    // No source timestamp: NO_SOURCE_TS drops it even when asked.
    let n = encode_raw(builtin::UINT32, 4, 7, status::GOOD, NO_SOURCE_TS, 6, true, true, &mut out);
    assert_eq!(out[0], 0x09);
    assert_eq!(n, 2 + 4 + 8);
    assert_eq!(ENCODED_MAX, 30);
}

#[test]
fn conversions() {
    use builtin::*;
    assert_eq!(default_value(INT32), Variant::Int32(0));
    assert_eq!(default_value(STRING), Variant::string(""));
    assert_eq!(default_value(NODEID), Variant::Empty);
    assert_eq!(bits_as_f64(INT16, (-3i16) as u16 as u64), Some(-3.0));
    assert_eq!(bits_as_f64(FLOAT, 1.5f32.to_bits() as u64), Some(1.5));
    assert_eq!(bits_as_f64(BOOLEAN, 1), None);
    assert_eq!(variant_as_f64(&Variant::UInt32(7)), Some(7.0));
    assert_eq!(variant_as_f64(&Variant::string("7")), None);
    assert_eq!(variant_from_f64(INT32, 2.6), Some(Variant::Int32(3)));
    assert_eq!(variant_from_f64(BYTE, 300.0), Some(Variant::Byte(255)), "integers saturate");
    assert_eq!(variant_from_f64(DOUBLE, 2.6), Some(Variant::Double(2.6)));
    assert_eq!(variant_from_f64(STRING, 1.0), None);
}

#[test]
fn change_stamps_of_a_block() {
    assert_eq!(BLOCK, 64);
    let stamp = new_stamp();
    let a = ValueCell::with_stamp(builtin::INT32, T0, stamp, 0);
    let b = ValueCell::with_stamp(builtin::INT32, T0, stamp, 5);
    assert!(std::ptr::eq(a.stamp(), b.stamp()));
    let before = stamp.load(Ordering::Acquire);
    b.write(&Variant::Int32(1), 0, T0, T0);
    let after_b = stamp.load(Ordering::Acquire);
    assert_ne!(after_b, before);
    assert_eq!(after_b >> 26, 5, "the top bits say which cell wrote last");
    a.write(&Variant::Int32(1), 0, T0, T0);
    assert_ne!(stamp.load(Ordering::Acquire), after_b);
    assert_eq!(stamp.load(Ordering::Acquire) >> 26, 0);
}

#[cfg(target_pointer_width = "64")]
#[test]
fn a_cell_fits_in_two_cache_lines() {
    assert!(std::mem::size_of::<ValueCell>() <= 128, "{} bytes", std::mem::size_of::<ValueCell>());
}

#[test]
fn cells_are_shared_between_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<ValueCell>();
}

/// Writers store (n, n) into (value, source timestamp); readers must never
/// see a value from one write with the timestamp of another.
#[test]
fn readers_never_see_a_torn_value() {
    let cell = Arc::new(ValueCell::new(builtin::INT64, 0));
    let stop = Instant::now() + Duration::from_millis(300);
    let writers: Vec<_> = (0..2)
        .map(|w| {
            let c = cell.clone();
            std::thread::spawn(move || {
                let mut n = w;
                while Instant::now() < stop {
                    for _ in 0..1000 {
                        n += 2;
                        c.write(&Variant::Int64(n), 0, n, -n);
                    }
                }
            })
        })
        .collect();
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let c = cell.clone();
            std::thread::spawn(move || {
                let mut reads = 0u64;
                // At least one batch, even if this thread starts after
                // `stop` (two spinning writers on a two-core runner).
                loop {
                    for _ in 0..1000 {
                        let s = c.read();
                        let Variant::Int64(v) = s.value else { panic!("{:?}", s.value) };
                        assert_eq!((v, -v), (s.source_ts, s.server_ts), "torn read");
                        let r = c.raw();
                        assert_eq!(r.bits as i64, r.source_ts, "torn raw read");
                        reads += 1;
                    }
                    if Instant::now() >= stop {
                        break;
                    }
                }
                reads
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    for r in readers {
        assert!(r.join().unwrap() > 0);
    }
}

#[test]
fn strings_are_consistent_under_concurrency_too() {
    let cell = Arc::new(ValueCell::new(builtin::STRING, 0));
    let stop = Instant::now() + Duration::from_millis(200);
    let c = cell.clone();
    let w = std::thread::spawn(move || {
        let mut n = 0i64;
        while Instant::now() < stop {
            n += 1;
            c.write(&Variant::string(&n.to_string()), 0, n, n);
        }
    });
    while Instant::now() < stop {
        let s = cell.read();
        if let Variant::String(Some(t)) = &s.value {
            if !t.is_empty() {
                assert_eq!(t.parse::<i64>().unwrap(), s.source_ts);
            }
        }
    }
    w.join().unwrap();
}
