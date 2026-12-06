//! Every service request body, on an activated session: a real client does
//! HEL, OpenSecureChannel (None), CreateSession and ActivateSession, then each
//! input becomes one request. The first byte picks the service, the rest is
//! sent as is after the request header. Publish is left out (its answer may
//! wait for a keep-alive). The client reconnects after a closed connection.
#![no_main]

#[path = "common.rs"]
mod common;

use fastua::client::Client;
use fastua::types::ids::*;
use libfuzzer_sys::fuzz_target;
use std::sync::Mutex;

const SERVICES: [u32; 28] = [
    READ_REQUEST,
    WRITE_REQUEST,
    BROWSE_REQUEST,
    BROWSE_NEXT_REQUEST,
    TRANSLATE_BROWSE_PATHS_REQUEST,
    REGISTER_NODES_REQUEST,
    UNREGISTER_NODES_REQUEST,
    GET_ENDPOINTS_REQUEST,
    FIND_SERVERS_REQUEST,
    CREATE_SESSION_REQUEST,
    ACTIVATE_SESSION_REQUEST,
    CLOSE_SESSION_REQUEST,
    REPUBLISH_REQUEST,
    CREATE_SUBSCRIPTION_REQUEST,
    MODIFY_SUBSCRIPTION_REQUEST,
    SET_PUBLISHING_MODE_REQUEST,
    DELETE_SUBSCRIPTIONS_REQUEST,
    TRANSFER_SUBSCRIPTIONS_REQUEST,
    CREATE_MONITORED_ITEMS_REQUEST,
    MODIFY_MONITORED_ITEMS_REQUEST,
    SET_MONITORING_MODE_REQUEST,
    SET_TRIGGERING_REQUEST,
    DELETE_MONITORED_ITEMS_REQUEST,
    CALL_REQUEST,
    CANCEL_REQUEST,
    HISTORY_READ_REQUEST,
    HISTORY_UPDATE_REQUEST,
    // An unknown type id: BadServiceUnsupported.
    1,
];

fn session() -> Client {
    let addr = common::server();
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).expect("connect");
    c.create_session("fuzz").expect("session");
    c
}

fuzz_target!(|data: &[u8]| {
    static CLIENT: Mutex<Option<Client>> = Mutex::new(None);
    let Some((&pick, body)) = data.split_first() else { return };
    let service = SERVICES[pick as usize % SERVICES.len()];
    let mut slot = CLIENT.lock().unwrap();
    let client = slot.get_or_insert_with(session);
    let ok = client.call(service, |w| w.raw(body)).is_ok();
    if !ok || service == CLOSE_SESSION_REQUEST {
        *slot = None;
    }
});
