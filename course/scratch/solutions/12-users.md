# Solution — Step 12, users

[Statement](../steps/12-users.md) · Reference code: [`server.rs`](../reference/src/server.rs), [`services/session.rs`](../reference/src/services/session.rs), [`services/attribute.rs`](../reference/src/services/attribute.rs), [`services/discovery.rs`](../reference/src/services/discovery.rs), [`main.rs`](../reference/src/main.rs).

The reference is the state after step 12: every file is complete.

## Solution 12.1 — Configuration and endpoints

[`Access`](../../../course/scratch/reference/src/server.rs#L14) · [`User`](../../../course/scratch/reference/src/server.rs#L21) · [`write_user_token_policies`](../../../course/scratch/reference/src/services/discovery.rs#L66) · [`parse_user`](../../../course/scratch/reference/src/main.rs#L40)

```rust
fn write_user_token_policies(w: &mut Writer, server: &Shared) {
    let mut policies: Vec<(&str, u32, Option<&str>)> = Vec::new();
    if server.config.anonymous.is_some() {
        policies.push((ANONYMOUS_POLICY, 0, None));
    }
    if !server.config.users.is_empty() && server.key.is_some() {
        policies.push((USERNAME_POLICY, 1, Some(crypto::POLICY_BASIC256SHA256)));
    }
    w.array(&policies, |w, (id, kind, policy)| {
        w.string(id);
        w.u32(*kind);
        w.str(None); // issued token type
        w.str(None); // issuer endpoint URL
        w.str(*policy);
    });
}
```

**How it works:** the policies are the same for every endpoint, None included: on a None endpoint, the token policy still tells the client to encrypt the password with Basic256Sha256 and the server certificate, which is why the user name policy needs a certificate even there.

**Common mistakes:** offering the user name policy without a certificate (the client has nothing to encrypt the password with); leaving the anonymous policy in the endpoints when anonymous sessions are refused (UaExpert then offers a login that always fails).

## Solution 12.2 — The identity

[`check_identity`](../../../course/scratch/reference/src/services/session.rs#L145) · [`password`](../../../course/scratch/reference/src/services/session.rs#L180)

**Approach, step by step:** split "what is the password?" (decryption, the nonce, the channel mode) from "who is it?" (the user list). Each half returns its own errors.

```rust
fn check_identity(conn: &Connection, s: usize, token: &ExtensionObject) -> Result<Access, u32> {
    let config = &conn.server.config;
    let mut r = Reader::new(&token.body);
    match token.type_id.as_ns0() {
        Some(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING) => {
            let policy = r.str()?;
            match config.anonymous {
                Some(access) if policy == Some(ANONYMOUS_POLICY) => Ok(access),
                _ => Err(status::BAD_IDENTITY_TOKEN_REJECTED),
            }
        }
        Some(ids::USERNAME_IDENTITY_TOKEN_ENCODING) => {
            let policy = r.str()?;
            let name = r.string()?;
            let secret = r.bytes()?.unwrap_or(&[]);
            let algorithm = r.str()?.unwrap_or("");
            if policy != Some(USERNAME_POLICY) {
                return Err(status::BAD_IDENTITY_TOKEN_REJECTED);
            }
            let password = password(conn, s, secret, algorithm)?;
            config
                .users
                .iter()
                .find(|u| u.name == name && u.password.as_bytes() == password.as_slice())
                .map(|u| u.access)
                .ok_or(status::BAD_USER_ACCESS_DENIED)
        }
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}

fn password(conn: &Connection, s: usize, secret: &[u8], algorithm: &str) -> Result<Vec<u8>, u32> {
    let mode = conn.channel.as_ref().and_then(|c| c.security.as_ref()).map(|sec| sec.mode);
    match algorithm {
        "" if mode == Some(Mode::SignAndEncrypt) => Ok(secret.to_vec()),
        "" => Err(status::BAD_IDENTITY_TOKEN_REJECTED),
        crypto::RSA_OAEP => {
            let key = conn.server.key.as_ref().ok_or(status::BAD_IDENTITY_TOKEN_REJECTED)?;
            let plain = key.decrypt(secret).map_err(|_| status::BAD_IDENTITY_TOKEN_INVALID)?;
            let mut r = Reader::new(&plain);
            let len = r.u32()? as usize;
            let rest = r.take(len)?;
            let nonce = &conn.sessions[s].nonce;
            let pw_len = len.checked_sub(nonce.len()).ok_or(status::BAD_IDENTITY_TOKEN_INVALID)?;
            if &rest[pw_len..] != nonce.as_slice() {
                return Err(status::BAD_IDENTITY_TOKEN_INVALID);
            }
            Ok(rest[..pw_len].to_vec())
        }
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}
```

**How it works:**

- `r.take(len)?` refuses a length larger than the decrypted text (a decoding error, so Bad_DecodingError): no out-of-bounds slice.
- The match on `(algorithm, mode)` with guards reads like the rule of § 1.2: clear text only if the channel encrypts.
- `activate_session` calls `check_client_signature` (step 11) then `check_identity`, and only then sets `activated`, `access` and the new nonce: a failed login changes nothing.

**Common mistakes:** checking the nonce of the *new* ActivateSession response (not yet sent, so the client could not have used it); returning Bad_UserAccessDenied for an unknown user but Bad_IdentityTokenInvalid for a wrong password (it tells an attacker which names exist); accepting a clear password on a Sign channel (it travels readable on the network).

## Solution 12.3 — Rights in the services

[`read_attribute`](../../../course/scratch/reference/src/services/attribute.rs#L54) · [`write_value`](../../../course/scratch/reference/src/services/attribute.rs#L147)

```rust
// read_attribute:
(ACCESS_LEVEL, Some(v)) => Variant::Byte(if v.writable { READ | WRITE } else { READ }),
(USER_ACCESS_LEVEL, Some(v)) => {
    Variant::Byte(if v.writable && access == Access::ReadWrite { READ | WRITE } else { READ })
}

// write_value, after the writable check:
if access != Access::ReadWrite {
    return status::BAD_USER_ACCESS_DENIED;
}
```

**How it works:** the services take `access` from `conn.sessions[s].access`, copied once per request (`Access` is `Copy`). A client that reads UserAccessLevel before writing (UaExpert does, to grey out the value) learns the user's rights without trying.

**Common mistakes:** checking the rights in the dispatch for the whole Write request (a read-only user could not even get per-item results, and a write to a read-only variable would report the user instead of the variable).
