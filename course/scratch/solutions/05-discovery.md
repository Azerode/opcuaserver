# Solution — Step 5, discovery

[Statement](../steps/05-discovery.md) · Reference code: [`services/discovery.rs`](../reference/src/services/discovery.rs), [`services/mod.rs`](../reference/src/services/mod.rs).

The reference also offers the Basic256Sha256 endpoints (step 11) and the user name policy (step 12); the code below is the state after step 5.

## Solution 5.1 — Dispatch

[`begin`](../../../course/scratch/reference/src/services/mod.rs#L55) · [`Reply`](../../../course/scratch/reference/src/services/mod.rs#L70) · [`handle`](../../../course/scratch/reference/src/services/mod.rs#L79) · [`dispatch`](../../../course/scratch/reference/src/services/mod.rs#L92)

**Approach, step by step:** decide the one signature every service shares, then write `handle` once around it. The rule "decode, work, write, or return a code" makes each service read top to bottom, and `?` does the error plumbing.

```rust
impl From<DecodeError> for u32 {
    fn from(_: DecodeError) -> u32 {
        status::BAD_DECODING_ERROR
    }
}

pub fn begin(w: &mut Writer, response_type: u32, hdr: &RequestHeader) {
    w.node_id(&NodeId::ns0(response_type));
    write_response_header(w, hdr.handle, status::GOOD);
}

pub enum Reply {
    Now,
}

pub fn handle(conn: &mut Connection, request_id: u32, body: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(body);
    let Ok(type_id) = r.node_id() else { return Some(service_fault(0, status::BAD_DECODING_ERROR)) };
    let Ok(hdr) = read_request_header(&mut r) else { return Some(service_fault(0, status::BAD_DECODING_ERROR)) };
    let mut out = Vec::with_capacity(256);
    let mut w = Writer::new(&mut out);
    match dispatch(conn, type_id.as_ns0().unwrap_or(0), &mut r, &hdr, &mut w) {
        Ok(Reply::Now) => Some(out),
        Err(code) => Some(service_fault(hdr.handle, code)),
    }
}

fn dispatch(conn: &mut Connection, type_id: u32, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    match type_id {
        ids::GET_ENDPOINTS_REQUEST => discovery::get_endpoints(conn, r, hdr, w),
        ids::FIND_SERVERS_REQUEST => discovery::find_servers(conn, r, hdr, w),
        _ => Err(status::BAD_SERVICE_UNSUPPORTED),
    }
}
```

**How it works:**

- A type id outside namespace 0 (`as_ns0()` is `None`) becomes 0, which no arm matches: Bad_ServiceUnsupported.
- On `Err`, `out` is dropped with whatever the service had written: the fault is built from scratch.
- `request_id` is not used yet; the reference passes it on because Publish (step 10) needs it to answer later.

**Common mistakes:** matching on the request's *data type* id (426 for GetEndpointsRequest) instead of its *encoding* id (428); writing the response header before the request is fully decoded, then failing (harmless here thanks to the fresh buffer, but a bug in a server that writes straight into the socket buffer).

## Solution 5.2 — GetEndpoints

[`write_application_description`](../../../course/scratch/reference/src/services/discovery.rs#L19) · [`write_endpoints`](../../../course/scratch/reference/src/services/discovery.rs#L42) · [`get_endpoints`](../../../course/scratch/reference/src/services/discovery.rs#L85)

**Approach, step by step:** write the structures in the order of § 1.1 and § 1.2 of the statement, one `w.` call per field, with a comment for each null one. Then the service is three reads and two writes.

```rust
pub const TRANSPORT_PROFILE: &str = "http://opcfoundation.org/UA-Profile/Transport/uatcp-uasc-uabinary";
pub const ANONYMOUS_POLICY: &str = "anonymous";

pub fn write_application_description(w: &mut Writer, server: &Shared) {
    let c = &server.config;
    w.string(&c.application_uri);
    w.string("urn:miniua"); // product URI
    w.localized_text(&LocalizedText::new(&c.application_name));
    w.u32(0); // ApplicationType Server
    w.str(None); // gateway server URI
    w.str(None); // discovery profile URI
    w.array(&[c.endpoint_url.as_str()], |w, url| w.string(url));
}

pub fn write_endpoints(w: &mut Writer, server: &Shared) {
    w.i32(1); // one endpoint
    w.string(&server.config.endpoint_url);
    write_application_description(w, server);
    w.bytes(None); // no certificate yet
    w.u32(1); // MessageSecurityMode None
    w.string(crypto::POLICY_NONE);
    w.i32(1); // one user token policy
    w.string(ANONYMOUS_POLICY);
    w.u32(0); // Anonymous
    w.str(None);
    w.str(None);
    w.str(None);
    w.string(TRANSPORT_PROFILE);
    w.u8(0); // security level
}

pub fn get_endpoints(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let _endpoint_url = r.str()?;
    let _locale_ids = r.array(4, |r| r.str().map(|_| ()))?;
    let _profile_uris = r.array(4, |r| r.str().map(|_| ()))?;
    begin(w, ids::GET_ENDPOINTS_RESPONSE, hdr);
    write_endpoints(w, &conn.server);
    Ok(Reply::Now)
}
```

**How it works:**

- The reference generalises `write_endpoints` with [`endpoints`](../../../course/scratch/reference/src/services/discovery.rs#L32), a list of (policy, mode) pairs, and `write_user_token_policies`: at step 11 the list grows to three endpoints and the certificate is filled in, without touching the writer.
- The arrays of the request are read with a small maximum (4): a client sends zero or one locale and profile. A longer array is refused by `r.array` with a decoding error, before any allocation.
- `MINIUA_HOST`: `main.rs` builds the endpoint URL from it (default `localhost`), so that a client on another machine is told an address it can reach.

**Common mistakes:** a null PolicyId (UaExpert refuses the endpoint); SecurityMode 0 (that is "Invalid", None is 1); a missing SecurityLevel byte at the end (the client fails to decode the *next* endpoint, or reports trailing bytes).

## Solution 5.3 — FindServers

[`find_servers`](../../../course/scratch/reference/src/services/discovery.rs#L95)

```rust
pub fn find_servers(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let _endpoint_url = r.str()?;
    let _locale_ids = r.array(4, |r| r.str().map(|_| ()))?;
    let server_uris = r.array(4, |r| r.string())?;
    begin(w, ids::FIND_SERVERS_RESPONSE, hdr);
    let ours = &conn.server.config.application_uri;
    if server_uris.is_empty() || server_uris.contains(ours) {
        w.i32(1);
        write_application_description(w, &conn.server);
    } else {
        w.i32(0);
    }
    Ok(Reply::Now)
}
```

**How it works:** the filter is the only logic. `r.string()` turns a null string into an empty one, which never equals a real URI.

**Common mistakes:** returning a ServiceFault when the filter matches nothing: an empty array is the right answer.
