# Solution — Step 40, the client: connection, secure channel, session

[Statement](../steps/40-client-connection-and-session.md) · Reference code: fastua's [`client/mod.rs`](../../../crates/fastua/src/client/mod.rs), [`client/secure.rs`](../../../crates/fastua/src/client/secure.rs), [`client/session.rs`](../../../crates/fastua/src/client/session.rs).

## Solution 40.1 — Connection and requests

[`Client`](../../../crates/fastua/src/client/mod.rs#L23) · [`connect_with`](../../../crates/fastua/src/client/mod.rs#L111) · [`read_chunk`](../../../crates/fastua/src/client/mod.rs#L164) · [`call`](../../../crates/fastua/src/client/mod.rs#L220) · [`push_request`](../../../crates/fastua/src/client/mod.rs#L231) · [`read_response`](../../../crates/fastua/src/client/mod.rs#L249)

**Approach, step by step:**

1. Connect, disable Nagle, write the Hello into the send buffer and patch its length, read the Acknowledge.
2. Open the secure channel (`open(0)`, §40.2).
3. For a request: reserve the 24 bytes of the chunk and sequence headers, write the type id, the RequestHeader and the body, protect the chunk, send it.
4. For a response: read chunks until the final one, keep the bodies, decode the type id.

```rust
fn connect_with(addr: &str, endpoint: &str, sec: Option<Secure>) -> io::Result<Client> {
    let stream = TcpStream::connect(addr)?;
    stream.set_nodelay(true)?;
    let mut c = Client {
        stream,
        channel_id: 0,
        token_id: 0,
        // ECC sequence numbers start at 0.
        seq: if sec.as_ref().is_some_and(|s| s.policy.is_ecc()) { 0 } else { 1 },
        last_rx_seq: 0,
        request_id: 1,
        handle: 1,
        auth_token: NodeId::NULL,
        tx: Vec::with_capacity(65536),
        rx: Vec::with_capacity(65536),
        spin: false,
        ecdh: None,
        sec,
        https: None,
    };
    let mut w = Writer::new(&mut c.tx);
    w.raw(b"HELF");
    w.u32(0);
    w.u32(0);
    w.u32(65535);
    w.u32(65535);
    w.u32(0);
    w.u32(0);
    w.string(endpoint);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    c.stream.write_all(&c.tx)?;
    let (ty, _) = c.read_chunk()?;
    if &ty != b"ACK" {
        return Err(invalid("expected ACK"));
    }
    c.open(0)?;
    Ok(c)
}
```

```rust
fn read_chunk(&mut self) -> io::Result<([u8; 3], u8)> {
    if let Some(h) = &mut self.https {
        h.read(&mut self.rx)?;
        return Ok((*b"MSG", b'F'));
    }
    let mut hdr = [0u8; 8];
    if self.spin {
        // Wait for data without sleeping; MSG_PEEK leaves it in the socket.
        let mut b = [0u8; 1];
        while crate::net::try_peek(&self.stream, &mut b)?.is_none() {
            std::hint::spin_loop();
        }
    }
    self.stream.read_exact(&mut hdr)?;
    let size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
    if size < 8 {
        return Err(invalid("bad chunk size"));
    }
    self.rx.resize(size - 8, 0);
    self.stream.read_exact(&mut self.rx)?;
    if &hdr[0..3] == b"ERR" {
        let mut r = Reader::new(&self.rx);
        let code = r.u32().unwrap_or(0);
        return Err(invalid(&format!("server error 0x{code:08X}")));
    }
    if &hdr[0..3] == b"MSG" {
        self.unprotect(&hdr)?;
    }
    Ok(([hdr[0], hdr[1], hdr[2]], hdr[3]))
}
```

```rust
pub fn call(&mut self, request_type: u32, body: impl FnOnce(&mut Writer)) -> io::Result<(u32, &[u8])> {
    let mut tx = std::mem::take(&mut self.tx);
    tx.clear();
    self.push_request(&mut tx, request_type, body);
    let r = self.transmit(&tx);
    self.tx = tx;
    r?;
    self.read_response()
}

fn push_request(&mut self, tx: &mut Vec<u8>, request_type: u32, body: impl FnOnce(&mut Writer)) {
    let start = tx.len();
    tx.resize(start + 24, 0);
    let mut w = Writer::new(tx);
    w.node_id(&NodeId::ns0(request_type));
    Self::write_request_header(&mut w, &self.auth_token, self.handle, self.ecdh);
    body(&mut w);
    if self.sec.as_ref().is_some_and(|s| s.ecc_keys.is_some()) {
        self.seal_ecc(tx, start);
    } else {
        self.sign_and_encrypt(tx, start);
    }
    self.seq = self.seq.wrapping_add(1);
    self.request_id += 1;
    self.handle += 1;
}

fn read_response(&mut self) -> io::Result<(u32, &[u8])> {
    let mut body = Vec::new();
    loop {
        let (ty, chunk) = self.read_chunk()?;
        if &ty != b"MSG" {
            return Err(invalid("expected MSG"));
        }
        body.extend_from_slice(&self.rx[16..]);
        if chunk == b'F' {
            break;
        }
    }
    self.rx = body;
    let mut r = Reader::new(&self.rx);
    let ty = r.node_id().map_err(|_| invalid("bad type id"))?;
    let at = r.position();
    Ok((ty.as_ns0().unwrap_or(0), &self.rx[at..]))
}
```

**How it works:** `call` takes `self.tx` out with `std::mem::take`, so that `push_request` can borrow `self` mutably while writing into the buffer, and puts it back afterwards: the buffer keeps its capacity across requests. The body closure (`impl FnOnce(&mut Writer)`) writes straight after the header: no intermediate `Vec` per request. `read_chunk` reads exactly the 8-byte header, then exactly the announced size; an `ERR` message becomes an error with its status code in the text. `transmit` and `read_chunk` also serve HTTPS (step 41): there, each chunk body is one POST and each response one HTTP body.

**Common mistakes:** a size from the header used without a check (a size below 8 underflows); sending the Hello and OPN in one write before the ACK (allowed by TCP but the server may answer the Hello with an error first; fastua reads the ACK before sending the OPN).

## Solution 40.2 — OpenSecureChannel and chunk protection

[`open`](../../../crates/fastua/src/client/secure.rs#L114) · [`derive_channel_keys`](../../../crates/fastua/src/client/secure.rs#L291) · [`sign_and_encrypt`](../../../crates/fastua/src/client/secure.rs#L343) · [`seal_ecc`](../../../crates/fastua/src/client/secure.rs#L327) · [`unprotect`](../../../crates/fastua/src/client/secure.rs#L55)

**Approach, step by step:**

1. Make the client nonce: random bytes for RSA, an ephemeral public key for ECC.
2. Write the request body, then the chunk: asymmetric header, signature, and for RSA the encryption with the server's public key.
3. Read and check the response chunk, extract the server nonce and the new token.
4. Derive the keys of both directions and install them.

```rust
pub fn open(&mut self, request_type: u32) -> io::Result<()> {
    let (policy, mode) = self.sec.as_ref().map(|s| (s.policy, s.mode)).unwrap_or((Policy::None, Mode::None));
    let (client_nonce, eph) = client_nonce(policy)?;
    let body = self.open_request_body(request_type, mode, &client_nonce);
    let request_sig = self.write_open_chunk(policy, body)?;
    self.stream.write_all(&self.tx)?;
    let hdr = self.read_open_chunk()?;
    let plain = self.open_response_plain(policy, &hdr, &request_sig)?;
    let server_nonce = self.parse_open_response(&plain)?;
    self.derive_channel_keys(policy, mode, eph, &client_nonce, &server_nonce)
}
```

```rust
pub(super) fn derive_channel_keys(
    &mut self,
    policy: Policy,
    mode: Mode,
    eph: Option<ecc::Ephemeral>,
    client_nonce: &[u8],
    server_nonce: &[u8],
) -> io::Result<()> {
    let p = || invalid("bad OPN response");
    let Some(sec) = &mut self.sec else { return Ok(()) };
    match (policy.ecc(), eph) {
        (Some(suite), Some(eph)) if !suite.is_aead() => {
            let secret = eph.agree(suite, server_nonce).map_err(|_| p())?;
            let encrypt = mode == Mode::SignAndEncrypt;
            let keys = LegacyKeys::derive(suite, &secret, client_nonce, server_nonce, encrypt);
            sec.legacy_keys = Some(keys.map_err(|_| p())?);
        }
        (Some(suite), Some(eph)) => {
            let secret = eph.agree(suite, server_nonce).map_err(|_| p())?;
            let keys = EccKeys::derive(suite, &mut sec.ikm, &secret, client_nonce, server_nonce);
            sec.ecc_keys = Some(keys.map_err(|_| p())?);
        }
        _ => sec.keys = Some(ChannelKeys::derive(policy, client_nonce, server_nonce).map_err(|_| p())?),
    }
    Ok(())
}
```

```rust
pub(super) fn sign_and_encrypt(&self, tx: &mut Vec<u8>, start: usize) {
    let mode = self.sec.as_ref().map_or(Mode::None, |s| s.mode);
    let legacy = self.sec.as_ref().and_then(|s| s.legacy_keys.as_ref());
    let sym_sig = legacy.map_or(SYM_SIGNATURE_LEN, |k| k.remote.sig_len());
    if mode == Mode::SignAndEncrypt {
        let plain = tx.len() - start - SYM_CLEAR_LEN;
        let (pad, _) = crypto::padding(plain, sym_sig, AES_BLOCK, false);
        tx.extend(std::iter::repeat_n(pad as u8, pad + 1));
    }
    let sig_len = if mode == Mode::None { 0 } else { sym_sig };
    self.fill_msg_header(&mut tx[start..], sig_len);
    if mode == Mode::None {
        return;
    }
    if let Some(k) = legacy {
        let sig = k.remote.sign_parts(&[&tx[start..]]);
        tx.extend_from_slice(sig.as_ref());
        if mode == Mode::SignAndEncrypt {
            k.remote.encrypt(&mut tx[start + SYM_CLEAR_LEN..]).expect("encrypt");
        }
    } else {
        let keys = &self.sec.as_ref().unwrap().keys.as_ref().expect("channel keys").remote;
        let sig = keys.sign(&tx[start..]);
        tx.extend_from_slice(&sig);
        if mode == Mode::SignAndEncrypt {
            keys.encrypt(&mut tx[start + SYM_CLEAR_LEN..]).expect("encrypt");
        }
    }
}

pub(super) fn seal_ecc(&self, tx: &mut Vec<u8>, start: usize) {
    let sec = self.sec.as_ref().expect("secure channel");
    let k = sec.ecc_keys.as_ref().expect("ECC keys");
    self.fill_msg_header(&mut tx[start..], TAG_LEN);
    let prev = self.seq.wrapping_sub(1);
    let tag = if sec.mode == Mode::SignAndEncrypt {
        let (aad, data) = tx[start..].split_at_mut(SYM_CLEAR_LEN);
        k.remote.seal(self.token_id, prev, aad, data)
    } else {
        k.remote.seal(self.token_id, prev, &tx[start..], &mut [])
    };
    tx.extend_from_slice(&tag.expect("seal"));
}
```

```rust
pub(super) fn unprotect(&mut self, hdr: &[u8; 8]) -> io::Result<()> {
    let Some(sec) = &self.sec else { return Ok(()) };
    if sec.mode == Mode::None {
        return Ok(());
    }
    let bad = || invalid("bad secured response");
    if let Some(k) = &sec.ecc_keys {
        let token = u32::from_le_bytes(self.rx[4..8].try_into().unwrap());
        let end = self.rx.len().checked_sub(TAG_LEN).filter(|&e| e >= 16).ok_or_else(bad)?;
        let (msg, tag) = self.rx.split_at_mut(end);
        if sec.mode == Mode::SignAndEncrypt {
            let mut aad = [0u8; 16];
            aad[..8].copy_from_slice(hdr);
            aad[8..].copy_from_slice(&msg[..8]);
            k.local.open(token, self.last_rx_seq, &aad, &mut msg[8..], tag).map_err(|_| bad())?;
        } else {
            let mut aad = hdr.to_vec();
            aad.extend_from_slice(msg);
            k.local.open(token, self.last_rx_seq, &aad, &mut [], tag).map_err(|_| bad())?;
        }
        self.rx.truncate(end);
        self.last_rx_seq = u32::from_le_bytes(self.rx[8..12].try_into().unwrap());
        return Ok(());
    }
    if let Some(k) = &sec.legacy_keys {
        let k = &k.local;
        if sec.mode == Mode::SignAndEncrypt {
            k.decrypt(&mut self.rx[8..]).map_err(|_| bad())?;
        }
        let end = self.rx.len().checked_sub(k.sig_len()).filter(|&e| e >= 16).ok_or_else(bad)?;
        if !k.verify_parts(&[hdr, &self.rx[..end]], &self.rx[end..]) {
            return Err(invalid("response signature invalid"));
        }
        let end = if sec.mode == Mode::SignAndEncrypt {
            8 + crate::channel::strip_padding(&self.rx[8..end], false).ok_or_else(bad)?
        } else {
            end
        };
        self.rx.truncate(end);
        return Ok(());
    }
    let keys = &sec.keys.as_ref().ok_or_else(|| invalid("no keys"))?.local;
    if sec.mode == Mode::SignAndEncrypt {
        keys.decrypt(&mut self.rx[8..]).map_err(|_| bad())?;
    }
    let end = self.rx.len().checked_sub(SYM_SIGNATURE_LEN).filter(|&e| e >= 16).ok_or_else(bad)?;
    if !keys.verify_parts(&[hdr, &self.rx[..end]], &self.rx[end..]) {
        return Err(invalid("response signature invalid"));
    }
    let end = if sec.mode == Mode::SignAndEncrypt {
        8 + crate::channel::strip_padding(&self.rx[8..end], false).ok_or_else(bad)?
    } else {
        end
    };
    self.rx.truncate(end);
    Ok(())
}
```

**How it works:** the client reuses the server's crypto (`ChannelKeys`, `EccKeys`, `LegacyKeys` of steps 23 and 25), in the server's view: the keys called `remote` are the ones the client seals with, `local` the ones it opens with. `open` is the same function for issue and renewal; on renewal the new keys replace the old ones only after the response has been verified, so a failed renewal leaves a working channel. `unprotect` works in place on `rx`: verify the signature or tag, decrypt, then trim the padding and signature by truncating the vector.

**Common mistakes:** checking the padding before the signature (a padding oracle: verify first, then strip); forgetting that SignAndEncrypt on RSA pads to the block size including the padding byte itself.

## Solution 40.3 — CreateSession and ActivateSession

[`create_session_as`](../../../crates/fastua/src/client/session.rs#L237) · [`send_create_session`](../../../crates/fastua/src/client/session.rs#L264) · [`session_signature`](../../../crates/fastua/src/client/session.rs#L131) · [`ecc_secret`](../../../crates/fastua/src/client/session.rs#L176)

```rust
pub fn create_session_as(&mut self, name: &str, user: Option<(&str, &str)>) -> io::Result<()> {
    let ecc_suite = self.sec.as_ref().and_then(|s| s.policy.ecc());
    self.ecdh = if user.is_some() { ecc_suite.map(|s| s.uri()) } else { None };
    let mut client_nonce = [0u8; 32];
    crate::server::random_bytes(&mut client_nonce);
    let reply = self.send_create_session(name, &client_nonce)?;
    let signature = match &self.sec {
        Some(sec) => session_signature(sec, &client_nonce, &reply)?,
        None => None,
    };
    self.auth_token = reply.token.clone();
    let token_data = match (user, ecc_suite) {
        (None, _) => None,
        (Some((u, p)), None) => Some((u.to_string(), p.as_bytes().to_vec())),
        (Some((u, p)), Some(suite)) => {
            let (public, sig) = reply.server_key.as_ref().ok_or_else(|| invalid("no ECDHKey from the server"))?;
            let sec = self.sec.as_ref().unwrap();
            suite.verify(&sec.server.rsa_public_key, public, sig).map_err(|_| invalid("ECDHKey signature"))?;
            Some((u.to_string(), ecc_secret(suite, sec, public, &reply.server_nonce, p.as_bytes())?))
        }
    };
    let res = self.send_activate_session(&reply, signature, token_data);
    self.ecdh = None;
    res
}
```

```rust
pub(super) fn send_create_session(&mut self, name: &str, client_nonce: &[u8]) -> io::Result<CreateSessionReply> {
    let cert = match &self.sec {
        Some(s) => Some(s.cert.clone()),
        None => self.https.as_ref().and_then(|h| h.cert.clone()),
    };
    let (ty, body) =
        self.call(ids::CREATE_SESSION_REQUEST, |w| write_create_session(w, name, client_nonce, cert.as_deref()))?;
    if ty != ids::CREATE_SESSION_RESPONSE {
        return Err(invalid(&format!("CreateSession failed: {:08X}", service_result(body))));
    }
    let body = body.to_vec();
    let mut r = Reader::new(&body);
    let server_key = response_ecdh_key(&mut r).map_err(|_| invalid("bad header"))?;
    let _session_id = r.node_id().map_err(|_| invalid("bad session id"))?;
    let token = r.node_id().map_err(|_| invalid("bad token"))?;
    r.f64().map_err(|_| invalid("bad timeout"))?;
    let server_nonce = r.bytes().map_err(|_| invalid("bad nonce"))?.unwrap_or(&[]).to_vec();
    r.bytes().map_err(|_| invalid("bad certificate"))?;
    // PolicyIds of the anonymous and user name tokens the server offers on
    // our endpoint (they are server-defined strings).
    let (policy_uri, mode) = match &self.sec {
        Some(s) => (s.policy.uri(), s.mode as i32),
        None => (Policy::None.uri(), Mode::None as i32),
    };
    let endpoints = r.array(0, |r| read_endpoint(r)).map_err(|_| invalid("bad endpoints"))?;
    let anonymous_policy = token_policy(&endpoints, policy_uri, mode, 0, "anonymous");
    let username_policy = token_policy(&endpoints, policy_uri, mode, 1, crate::server::USERNAME_POLICY_ID);
    // The server signature is only checked on ECC channels.
    let server_signature = if self.sec.as_ref().is_some_and(|s| s.policy.is_ecc()) {
        r.array(0, |r| r.bytes().map(|_| ())).map_err(|_| invalid("bad software certificates"))?;
        r.str().map_err(|_| invalid("bad signature"))?;
        r.bytes().map_err(|_| invalid("bad signature"))?.unwrap_or(&[]).to_vec()
    } else {
        Vec::new()
    };
    Ok(CreateSessionReply { server_key, token, server_nonce, anonymous_policy, username_policy, server_signature })
}
```

```rust
pub(super) fn session_signature(
    sec: &Secure,
    client_nonce: &[u8],
    reply: &CreateSessionReply,
) -> io::Result<Option<(Option<&'static str>, Vec<u8>)>> {
    let server_nonce = &reply.server_nonce;
    Ok(match sec.policy.ecc() {
        Some(suite) if !suite.is_aead() => {
            // Deprecated policies: the RSA-style data, no algorithm.
            suite
                .verify(&sec.server.rsa_public_key, &[&sec.cert[..], client_nonce].concat(), &reply.server_signature)
                .map_err(|_| invalid("server signature invalid"))?;
            let data = [&sec.server.der[..], server_nonce].concat();
            Some((None, sec.ecc().sign(&data).map_err(|_| invalid("signing failed"))?))
        }
        Some(suite) => {
            // Channel-bound signatures (SecureChannelEnhancements).
            let bound = |first: &[u8], certs: &[&[u8]], last: &[u8]| {
                let mut d = sec.thumbprint.clone();
                d.extend_from_slice(first);
                for c in certs {
                    d.extend_from_slice(&suite.certificate_hash(c));
                }
                d.extend_from_slice(last);
                d
            };
            let data = bound(client_nonce, &[&sec.server.der, &sec.cert], server_nonce);
            suite
                .verify(&sec.server.rsa_public_key, &data, &reply.server_signature)
                .map_err(|_| invalid("server signature invalid"))?;
            let data = bound(server_nonce, &[&sec.server.der, &sec.server.der, &sec.cert], client_nonce);
            Some((None, sec.ecc().sign(&data).map_err(|_| invalid("signing failed"))?))
        }
        None if sec.policy != Policy::None => {
            let mut data = sec.server.der.clone();
            data.extend_from_slice(server_nonce);
            let sig = sec.policy.asym_sign(&sec.rsa().sign, &data).map_err(|_| invalid("signing failed"))?;
            Some((Some(sec.policy.asym_signature_uri()), sig))
        }
        None => None,
    })
}
```

```rust
pub(super) fn ecc_secret(
    suite: ecc::Suite,
    sec: &Secure,
    receiver: &[u8],
    nonce: &[u8],
    secret: &[u8],
) -> io::Result<Vec<u8>> {
    let e = |_| invalid("EccEncryptedSecret");
    let eph = ecc::Ephemeral::generate(suite).map_err(e)?;
    let sender = eph.public.clone();
    let mut plain = Vec::new();
    {
        let mut w = Writer::new(&mut plain);
        w.bytes(Some(nonce));
        w.bytes(Some(secret));
    }
    let m = (plain.len() + 2) % 16;
    let mut pad = if m == 0 { 0 } else { 16 - m };
    if pad + secret.len() < 16 {
        pad += 16;
    }
    plain.extend(std::iter::repeat_n(pad as u8, pad));
    plain.extend_from_slice(&(pad as u16).to_le_bytes());
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.node_id(&NodeId::ns0(ids::ECC_ENCRYPTED_SECRET));
    w.u8(1);
    w.u32(0); // patched
    w.string(suite.uri());
    w.bytes(Some(&sec.cert));
    w.i64(now_ticks());
    w.u16((8 + sender.len() + receiver.len()) as u16);
    w.bytes(Some(&sender));
    w.bytes(Some(receiver));
    let payload_at = w.len();
    let tag_len = if suite.is_aead() { ecc::TAG_LEN } else { 0 };
    let len = (payload_at + plain.len() + tag_len + suite.signature_len() - 9) as u32;
    w.patch_u32(5, len);
    if suite.is_aead() {
        let keys = eph.secret_keys(suite, receiver, &sender, receiver).map_err(e)?;
        let tag = keys.seal(0, 0, &out, &mut plain).map_err(e)?;
        out.extend_from_slice(&plain);
        out.extend_from_slice(&tag);
    } else {
        eph.secret_cbc(suite, receiver, &sender, receiver).map_err(e)?.encrypt(&mut plain).map_err(e)?;
        out.extend_from_slice(&plain);
    }
    let sig = sec.ecc().sign(&out).map_err(e)?;
    out.extend_from_slice(&sig);
    Ok(out)
}
```

**How it works:** `ecdh` is set only for the CreateSession of a user login on an ECC channel: `write_request_header` then adds `ECDHPolicyUri` to the RequestHeader, and the server answers with an `ECDHKey` in its ResponseHeader (`response_ecdh_key`). The key is signed with the server's certificate key: the client verifies it before encrypting a password for it. The AEAD suites bind the session signatures to the channel (the ChannelThumbprint, then hashes of the certificates): a signature captured on one channel cannot be replayed on another. The PolicyIds are read from the endpoints in the CreateSession response, matching the channel's policy and mode.

**Common mistakes:** encrypting the EccEncryptedSecret for the server's certificate key (it is for the ephemeral `ECDHKey`); reusing the client nonce of the secure channel as the session nonce (two different nonces).

## When you are done — the answer

A real client calls **GetEndpoints** first, on a channel without security: the response lists each endpoint with its security policy, mode, user token policies and the **server certificate**. Before trusting it, the client checks it like the server checks clients (step 24): the chain up to a trusted CA or the certificate itself in the client's trust list, the validity dates, the key usage, the ApplicationUri in the subject alternative name equal to the one in the endpoint description, and the host name of the endpoint URL. An unknown certificate is shown to a person, who accepts it once; the client stores it in its own trust list.

fastua's test client gets the certificate from the test, which read it from the server's PKI directory: it trusts it by construction and checks nothing but the signatures that follow. On RSA channels it does not even check the server's CreateSession signature. That is fine for a client that only ever talks to a server started by the same test: the test controls both ends. For anything else, a client that skips these checks talks to whoever answers, and a man in the middle sees every value and every password.

## Going further

- Add `get_endpoints` to your client and use it in `connect_secure` when no server certificate is given; check the ApplicationUri and the host name as above.
- Check the server's signature on RSA channels too (`asym_verify` over the client certificate and nonce).
