# Toward fastua

After step 12, miniua is a working OPC UA server: about 3 600 lines that a generic client can browse, read, write, subscribe to, over an encrypted channel with user logins. fastua does all of that too, in some 25 000 lines. This page lists what the difference is made of, layer by layer, with where fastua does it and the module of the [main course](../README.md) that teaches it. Each step's own "Toward fastua" section gives the details for that step.

## 1. What a production server must add

These are not optional for a server that faces real clients and real networks.

| miniua | fastua | Where | Main course |
|---|---|---|---|
| Single-chunk messages (MaxChunkCount 1) | Requests and responses of any size split into chunks, reassembled with limits | [`channel.rs`](../../crates/fastua/src/channel.rs) | [module 2](../modules/02-ua-tcp.md) |
| Any client certificate accepted | A PKI: trusted, rejected and issuer stores, CRLs, validity and URI checks, rejected certificates saved for the administrator | [`pki.rs`](../../crates/fastua/src/pki.rs) | [module 7](../modules/07-security-rsa-pki.md) |
| Passwords in clear in `Config` | Salted PBKDF2 hashes in a users file, constant-time checks | [`users.rs`](../../crates/fastua/src/users.rs) | [module 5](../modules/05-sessions.md) |
| Sessions die with their connection | Sessions owned by the server, with timeouts; a client reconnects and reactivates its session on a new channel; subscriptions can be transferred | [`server.rs`](../../crates/fastua/src/server.rs), [`services/session.rs`](../../crates/fastua/src/services/session.rs) | [module 5](../modules/05-sessions.md) |
| New keys at once on Renew | The previous token accepted until the client switches; the channel lifetime enforced | [`channel.rs`](../../crates/fastua/src/channel.rs) | [module 2](../modules/02-ua-tcp.md) |
| A fixed demo address space | All of namespace 0 from the specification's NodeSet, plus nodes from a configuration file, reloaded without a restart | [`address_space.rs`](../../crates/fastua/src/address_space.rs), [`ns0.rs`](../../crates/fastua/src/ns0.rs), [`config.rs`](../../crates/fastua/src/config.rs), [`reload.rs`](../../crates/fastua/src/reload.rs) | [modules 3 and 4](../modules/03-address-space.md) |
| No Republish, queue of one per item | Retransmission queue and Republish, per-item queues with discard policy, sampling intervals, deadband filters | [`subscription/`](../../crates/fastua/src/subscription/mod.rs), [`services/subscription.rs`](../../crates/fastua/src/services/subscription.rs) | [module 9](../modules/09-subscriptions.md) |
| No index ranges | Index ranges on Read, Write and monitored items | [`services/attribute.rs`](../../crates/fastua/src/services/attribute.rs) | [module 6](../modules/06-attribute-and-view.md) |
| Diagnostics: none | Server and session diagnostics nodes, logging, metrics | [`diagnostics.rs`](../../crates/fastua/src/diagnostics.rs), [`logging.rs`](../../crates/fastua/src/logging.rs) | [module 15](../modules/15-performance-and-operations.md) |

## 2. Features miniua does not have

| Feature | Specification | fastua | Main course |
|---|---|---|---|
| Other security policies: Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss, the ECC policies (nistP256, nistP384, brainpool, curve25519) | Part 7, Part 6 §6.8 | [`crypto.rs`](../../crates/fastua/src/crypto.rs), [`ecc.rs`](../../crates/fastua/src/ecc.rs) | [modules 7 and 8](../modules/08-security-ecc.md) |
| X.509 user identities | Part 4 §7.41.4 | [`services/session.rs`](../../crates/fastua/src/services/session.rs) | [module 8](../modules/08-security-ecc.md) |
| Events, event filters, methods (Call) | Part 4 §5.11, §7.22; Part 5 | [`events.rs`](../../crates/fastua/src/events.rs) | [module 10](../modules/10-events-and-methods.md) |
| Historical access (HistoryRead, HistoryUpdate) | Part 11 | [`history.rs`](../../crates/fastua/src/history.rs), [`persist.rs`](../../crates/fastua/src/persist.rs) | [module 11](../modules/11-history.md) |
| Aggregates (Average, Min, Max, Count, Interpolative...) | Part 13 | [`aggregates.rs`](../../crates/fastua/src/aggregates.rs) | [module 12](../modules/12-aggregates.md) |
| Alarms and conditions | Part 9 | [`alarms.rs`](../../crates/fastua/src/alarms.rs) | [module 13](../modules/13-alarms.md) |
| HTTPS transport with the JSON and binary encodings | Part 6 §5.4, §7.4 | [`https.rs`](../../crates/fastua/src/https.rs), [`json.rs`](../../crates/fastua/src/json.rs) | [module 14](../modules/14-https-and-json.md) |
| Running as a Windows service or a systemd unit | | [`winservice.rs`](../../crates/fastua/src/winservice.rs), [`cli.rs`](../../crates/fastua/src/cli.rs) | [module 15](../modules/15-performance-and-operations.md) |

## 3. Making it fast

miniua is written to be read; fastua is written to answer a Read in microseconds and to serve thousands of connections. The design choices, each explained in the main course:

- **Decoding without copies.** miniua's `Reader` returns owned `String`s and `Vec`s; fastua's borrows slices of the receive buffer, and a request is decoded where it lies ([module 1](../modules/01-binary-encoding.md)).
- **One `recv` per request, protection in place.** miniua reads a frame into a new `Vec`, copies it to decrypt, copies the plain text again; fastua receives into a per-connection buffer, decrypts and checks the signature in that buffer, and writes the response into a reused send buffer ([module 2](../modules/02-ua-tcp.md), [module 15](../modules/15-performance-and-operations.md)).
- **Values without locks.** miniua's address space is behind an `RwLock`; a write blocks every reader. fastua's values are seqlock cells: a writer never waits for readers, a reader retries in the rare case it raced a write ([module 4](../modules/04-values-and-reload.md)).
- **An index-based address space.** NodeIds are resolved once to integer indexes; references are indexes, not NodeIds; subtype sets are precomputed ([module 3](../modules/03-address-space.md)).
- **Precise timers.** miniua waits with a `peek` and a millisecond timeout; fastua waits with `ppoll` and nanosecond deadlines, can busy-poll briefly for the lowest latency, and samples items at their own intervals ([module 9](../modules/09-subscriptions.md), [module 15](../modules/15-performance-and-operations.md)).

The repository measures all of this: `cargo run --release --example bench`, and [docs/performance.md](../../docs/performance.md).

## 4. Where to go from here

- Take any row of the tables above and add it to miniua: Republish (Part 4 §5.13.6) and index ranges are good first ones, multi-chunk messages a harder one. The tests of fastua (`crates/fastua/tests/`) show what each feature must do.
- Do the main course: each exercise blanks a function of fastua and asks you to write it again, so you meet the production version of what you built here.
- Run the interoperability suites of the repository against your server (see [docs/conformance.md](../../docs/conformance.md)): third-party stacks find what twelve steps of tests do not.
