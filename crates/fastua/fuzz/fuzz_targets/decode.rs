//! UA Binary decoding of untrusted bytes: every built-in type a request can
//! carry. The first byte picks the type; decoding repeats until the input is
//! used up or an error is returned. Must never panic, whatever the bytes.
#![no_main]

use fastua::codec::Reader;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&kind, rest)) = data.split_first() else { return };
    let mut r = Reader::new(rest);
    while r.remaining() > 0 {
        let ok = match kind % 9 {
            0 => r.variant().is_ok(),
            1 => r.data_value().is_ok(),
            2 => r.node_id().is_ok(),
            3 => r.expanded_node_id().is_ok(),
            4 => r.extension_object().is_ok(),
            5 => r.diagnostic_info().is_ok(),
            6 => r.localized_text().is_ok() && r.qualified_name().is_ok(),
            7 => r.numeric_value_id(kind & 0x80 != 0).is_some(),
            _ => r.array(1, |r| r.variant()).is_ok(),
        };
        if !ok {
            break;
        }
    }
});
