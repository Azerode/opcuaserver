//! UA JSON <-> UA Binary transcoding (opc.https with JSON encoding): both
//! directions on untrusted input. Must never panic.
#![no_main]

use fastua::json::Transcoder;
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    let namespaces: [Arc<str>; 2] = ["http://opcfoundation.org/UA/".into(), "urn:fuzz".into()];
    let t = Transcoder::new(&namespaces);
    let mut out = Vec::new();
    let _ = t.message_to_binary(data, &mut out);
    let _ = t.message_to_json(data);
});
