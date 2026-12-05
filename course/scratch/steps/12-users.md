# Step 12 — Users

A secure channel proves which *application* is talking; a session's **user identity** says which *person* (or service account) uses it, and what they may do. In this last step the server accepts **user names and passwords**, protects the passwords in transit, can refuse anonymous sessions, and gives each user rights: read-only users can read, but their writes are refused, and the UserAccessLevel attribute tells them so in advance.

| | |
|---|---|
| **Specification** | [Part 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) (UserIdentityToken: §7.41.2.2 password encryption), [§7.42](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.42) (UserTokenPolicy), [§5.6.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.3) (ActivateSession), [Part 3 §5.6.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6.2) (UserAccessLevel) |
| **You write** | `Access` and `User` in `src/server.rs`; identity checks in `src/services/session.rs`; the access checks in Read and Write; the user name token policy in discovery; `--user` in `main.rs` |
| **Tests** | [`tests/step12.rs`](../tests/step12.rs) · `cargo course scratch check 12` |
| **Solution** | [solutions/12-users.md](../solutions/12-users.md) |
| **Prerequisite** | step 11 |

## What you build

A server configured with users alice (read-write) and bob (read-only) lets alice write Setpoint and refuses bob's write with Bad_UserAccessDenied, while both read it. A wrong password or an unknown user is refused; a password in clear text is accepted only inside an encrypted channel; an encrypted password must carry this session's nonce. Anonymous sessions get configurable rights, or are refused.

## Learning goals

- check a UserNameIdentityToken and decrypt its password;
- see how the server nonce stops a recorded password from being replayed;
- enforce per-user rights in the services, and report them in UserAccessLevel.

## 1. What the specification says

### 1.1 The user name token

A **UserNameIdentityToken** (ExtensionObject, encoding 324) holds: PolicyId (String), UserName (String), Password (ByteString), EncryptionAlgorithm (String).

The endpoint's UserTokenPolicy for it (step 5) has TokenType 1 (UserName) and a **SecurityPolicyUri**: the policy the client uses to encrypt the password. miniua offers it only when it has users and a certificate, with Basic256Sha256, and a PolicyId of its choice (`"username"`).

### 1.2 The password ([§7.41.2.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41.2.2))

- **Encrypted** (EncryptionAlgorithm `http://www.w3.org/2001/04/xmlenc#rsa-oaep`): Password is the RSA-OAEP encryption, with the server certificate's key, of

  ```
  length (UInt32, little-endian) = bytes of password + bytes of nonce
  password (UTF-8)
  server nonce (the last nonce the server returned: CreateSession's, or the previous ActivateSession's)
  ```

  The server decrypts, checks that the bytes end with *its* nonce, and keeps what is before. Without the nonce check, an attacker who recorded one encrypted password could replay it in a session of their own.
- **In clear text** (EncryptionAlgorithm null or empty): only acceptable when the channel already encrypts (SignAndEncrypt). miniua refuses it otherwise with Bad_IdentityTokenRejected.

### 1.3 Errors

- PolicyId not offered, or a clear password outside SignAndEncrypt: Bad_IdentityTokenRejected (`0x80210000`).
- Password that does not decrypt, or carries another nonce: Bad_IdentityTokenInvalid (`0x80200000`).
- Unknown user or wrong password: Bad_UserAccessDenied (`0x801F0000`). Use the same code for both, so a client cannot find out which user names exist.
- Anonymous token while anonymous sessions are disabled: Bad_IdentityTokenRejected. A server that refuses anonymous sessions does not offer the anonymous policy in its endpoints.

### 1.4 Rights

miniua has two rights: **ReadOnly** and **ReadWrite**. The session takes the rights of its user (or the anonymous rights) when it is activated. Write refuses a read-only session with Bad_UserAccessDenied (after Bad_NotWritable: a variable nobody may write is not the user's fault). Read answers UserAccessLevel with CurrentWrite only if the variable is writable *and* the user may write.

## 2. The public items

In `src/server.rs`:

```rust
pub enum Access { ReadOnly, ReadWrite }             // Clone, Copy, Debug, PartialEq, Eq
pub struct User { pub name: String, pub password: String, pub access: Access }   // Clone, Debug
```

and two fields of `Config`: `anonymous: Option<Access>` (`Some(Access::ReadWrite)` in `Config::new`, `None` refuses anonymous sessions) and `users: Vec<User>` (empty in `Config::new`).

## 3. Tasks

### Task 12.1 — Configuration and endpoints ★☆☆

Add the public items. In discovery, write the anonymous policy only if `config.anonymous` is `Some`, and the user name policy (`"username"`, type 1, security policy Basic256Sha256) if there are users and a certificate. In `main.rs`, parse `--user name:password[:rw]` (read-only unless `:rw`).

### Task 12.2 — The identity ★★★

**How to proceed:**

1. `check_identity` now returns the session's `Access`. Anonymous: the configured rights, or Bad_IdentityTokenRejected if `None`.
2. User name (324): read the four fields, check the PolicyId, get the password with `password(conn, s, secret, algorithm)`, then find a user with this name and password and return its rights; none: Bad_UserAccessDenied.
3. `password`: an empty algorithm is the clear text, allowed only in SignAndEncrypt. RSA-OAEP: decrypt with the `ServerKey` (step 11), read the length, take that many bytes, check that they end with the session's nonce, return what is before. Any other algorithm: Bad_IdentityTokenInvalid.
4. Store the `Access` in the session when it is activated (and a default, ReadOnly, at creation).

**Pitfalls:**

- the nonce to check is the session's *current* one, before ActivateSession replaces it;
- `length − nonce length` can underflow on a malicious token: use `checked_sub`;
- compare passwords as bytes; a production server stores hashes and compares them in constant time (see Toward fastua).

### Task 12.3 — Rights in the services ★☆☆

Pass the session's `Access` to `read_attribute` (UserAccessLevel) and to `write_value` (check after the writable flag, before the range and the type).

### Validate

```sh
cargo course scratch check 12
```

This runs the tests of all twelve steps: your server is complete.

### When you are done

```sh
cargo run -- --cert server.der --key server.key.der --user alice:wonderland:rw --user bob:builder
```

In UaExpert, edit the server's connection, choose a secure endpoint and "Username", and log in as bob: the values read, but a write is refused. Log in as alice: it is accepted.

## 4. Toward fastua

fastua has the same two rights, but reads its users from a file that stores **password hashes** (salted PBKDF2-HMAC-SHA256), never the passwords, and checks them in constant time, an unknown user costing as much as a known one ([`Users::authenticate`](../../../crates/fastua/src/users.rs#L114)). It also accepts X.509 user certificates and ECC-encrypted secrets ([`user_name_login`](../../../crates/fastua/src/services/session.rs#L501), [`decrypt_secret`](../../../crates/fastua/src/services/session.rs#L343)), and emits an audit event for every login. Main course: [module 5](../../modules/05-sessions.md) and [module 8](../../modules/08-security-ecc.md).

That is the end of the steps. [Toward fastua](../toward-fastua.md) lists what miniua leaves out, and where fastua does it.
