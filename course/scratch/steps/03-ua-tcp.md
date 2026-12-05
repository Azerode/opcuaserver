# Step 3 — UA TCP: listen, Hello and Acknowledge

Your crate can encode values; now it becomes a server. OPC UA over `opc.tcp` starts with the **UA TCP** protocol: the client connects, says Hello with the sizes of its buffers, and the server answers Acknowledge with the sizes both will use. Anything wrong ends with an Error message and a closed socket. In this step you write the listening server, the reading of messages from the socket, and this handshake.

| | |
|---|---|
| **Specification** | [Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1) (UA TCP), [§7.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2) (message types) |
| **You write** | `src/transport.rs`, `src/server.rs`, `src/connection.rs`, `src/main.rs`; status codes in `src/types.rs` |
| **Tests** | [`tests/step03.rs`](../tests/step03.rs) · `cargo course scratch check 3` |
| **Solution** | [solutions/03-ua-tcp.md](../solutions/03-ua-tcp.md) |
| **Prerequisite** | steps 1 and 2; TCP and threads ([module 0, §2](../../modules/00-foundations.md)) |

## What you build

A `Server` that accepts TCP connections and serves each one in its own thread. Each connection reads the Hello, answers Acknowledge, then reads messages until the client leaves. For now any message after the Hello is unexpected: the next step gives them a meaning. And a binary, `cargo run`, that starts the server on port 4840.

## Learning goals

- read whole messages from a byte stream, with their size checked before anything is allocated;
- negotiate buffer sizes, each side bounded by the other;
- report protocol errors the way the specification asks;
- structure a server: shared configuration, one thread per connection.

## 1. What the specification says

### 1.1 The message header

TCP carries a stream of bytes with no boundaries. UA TCP cuts it into messages, each with an 8-byte header ([§7.1.2.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2.2)):

| Bytes | Field |
|---|---|
| 0-2 | MessageType: `HEL`, `ACK`, `ERR` (this step), `OPN`, `MSG`, `CLO` (next step) |
| 3 | Chunk type: `F` (final). Steps 4+ also meet `C` (intermediate) and `A` (abort) |
| 4-7 | MessageSize, UInt32, **including** the 8 header bytes |

### 1.2 Hello and Acknowledge

The first message must be a Hello (`HELF`) with these fields, all UInt32 except the last ([§7.1.2.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2.3)):

| Field | Meaning |
|---|---|
| ProtocolVersion | 0 |
| ReceiveBufferSize | the largest message the **client** can receive, at least 8 192 |
| SendBufferSize | the largest message the client will send, at least 8 192 |
| MaxMessageSize | largest message the client accepts, 0 for no limit |
| MaxChunkCount | most chunks per message the client accepts, 0 for no limit |
| EndpointUrl | String, at most 4 096 bytes |

The server answers an Acknowledge (`ACKF`, 28 bytes) with ProtocolVersion, then **its own** ReceiveBufferSize, SendBufferSize, MaxMessageSize and MaxChunkCount. The sizes are crossed: the server must not receive more than the client sends, nor send more than the client receives. So the server's receive size is `min(ours, client's SendBufferSize)`, and its send size `min(ours, client's ReceiveBufferSize)`.

miniua handles single-chunk messages only (fastua does chunking, see the end of this page): its buffer size is **65 535**, its MaxMessageSize is its receive size, and its MaxChunkCount **1**.

### 1.3 Errors

A fatal problem is reported with an Error message (`ERRF`): UInt32 StatusCode, then a String reason for humans. Then the server closes the connection. The status codes of this step:

| Code | Name | When |
|---|---|---|
| `0x807E0000` | Bad_TcpMessageTypeInvalid | the first message is not a Hello, a second Hello, an unknown message type, a size below 8 |
| `0x80800000` | Bad_TcpMessageTooLarge | a message larger than the receive size |
| `0x80820000` | Bad_TcpInternalError | a Hello with a buffer size below 8 192 |
| `0x80830000` | Bad_TcpEndpointUrlInvalid | an EndpointUrl longer than 4 096 bytes |
| `0x80070000` | Bad_DecodingError | a message that does not decode |

## 2. The public items

```rust
// miniua::server
#[derive(Clone, Debug)]
pub struct Config {
    pub endpoint_url: String,       // "opc.tcp://host:port", announced to clients
    pub application_uri: String,    // default "urn:miniua:server" (used from step 5)
    pub application_name: String,   // default "miniua" (used from step 5)
}
impl Config { pub fn new(endpoint_url: &str) -> Config; }

pub struct Server { /* private */ }
impl Server {
    pub fn new(config: Config) -> Server;
    pub fn serve(self, listener: std::net::TcpListener);   // never returns
}

// miniua::transport
pub fn error(code: u32, reason: &str) -> Vec<u8>;         // an encoded Error message
```

The tests bind a listener on `127.0.0.1:0` (a free port), give it to `serve` in a thread, and talk to it with raw bytes. Later steps add fields to `Config`; `Config::new` gives them their defaults, so the tests of this step keep compiling.

## 3. Tasks

### Task 3.1 — Status codes ★☆☆

Add to `src/types.rs` a module `pub mod status` with the codes of the table above as `pub const` (`GOOD = 0`, `BAD_TCP_MESSAGE_TYPE_INVALID = 0x807E_0000`...). Every later step adds its own.

### Task 3.2 — Reading a message ★★☆

In `src/transport.rs`, write a type for a message read from the socket (its type, its chunk byte, the bytes after the header), an error type, and `read_frame(stream, max)`.

**Why it matters:** this is the only place where bytes enter the server. Its checks protect everything above it.

**Before you start:** `std::io::Read::read_exact` reads exactly `n` bytes or fails; it loops over short reads for you.

**How to proceed:**

1. An error type with two cases: an I/O error (the client left: nothing to send) and a protocol error (a status code and a reason: send an Error, then close). Implement `From<io::Error>` and `From<DecodeError>` for it so that `?` works on both.
2. Read the 8-byte header. Check the size: below 8 is invalid, above `max` is too large. Only then allocate the body (`size - 8` bytes) and read it.

**Pitfalls:** allocating the body before checking the size lets a client make you allocate 4 GB with eight bytes.

### Task 3.3 — Hello, Acknowledge, Error ★★☆

Write the decoding of a Hello (with its two checks), the negotiated limits, and the encoding of Acknowledge and Error.

**How to proceed:**

1. `Hello::decode(body)`: the five UInt32, the URL; refuse a URL over 4 096 bytes, then buffer sizes below 8 192.
2. The negotiated sizes: `receive = min(65535, hello.send_buffer)`, `send = min(65535, hello.receive_buffer)`.
3. `acknowledge(limits) -> Vec<u8>`: `ACKF`, 28, then version 0, receive size, send size, max message size (= receive size), max chunk count (1).
4. `error(code, reason) -> Vec<u8>`: `ERRF`, a placeholder size, the code, the reason; then patch the size with `patch_u32(4, len)`.

**Pitfalls:** crossing the sizes the wrong way round. The test sends receive 8 192 and send 16 384, and expects your receive size to be 16 384.

### Task 3.4 — The server and its connections ★★☆

In `src/server.rs`, `Server::new` keeps the configuration in a structure shared by every connection (`Arc<Shared>`: later steps add the address space and counters to it). `serve` loops over `listener.incoming()` and starts a thread per connection. In `src/connection.rs`, a `Connection` holds the stream, the shared state and the negotiated limits; its `run` method:

1. reads the first message with a limit of 8 192 (nothing is negotiated yet);
2. checks that it is `HEL` with chunk `F`, decodes it, stores the limits, writes the Acknowledge;
3. then loops: read a message with the negotiated receive size; for now every type is unexpected (Bad_TcpMessageTypeInvalid);
4. on a protocol error, sends the Error message and returns (dropping the stream closes the socket); on an I/O error, returns.

**Why it matters:** one thread per connection keeps every step simple: a connection can block on its socket without blocking the others (the test keeps one connection idle while eight others connect).

**Pitfalls:**

- a failed `accept` (too many open files...) must not stop the server: skip it and go on;
- set `TCP_NODELAY` on each stream (`stream.set_nodelay(true)`): without it, the operating system may hold small responses for up to 40 ms waiting for more data (Nagle's algorithm), and every request pays it.

### Task 3.5 — The binary ★☆☆

Add `src/main.rs`: bind `0.0.0.0:4840` (or a `--port` argument), build a `Config` with the URL `opc.tcp://localhost:4840`, print it, and call `serve`. A package with both `src/lib.rs` and `src/main.rs` has a library and a binary of the same name; the binary uses the library as `miniua::...`.

### Validate

```sh
cargo course scratch check 3
```

### When you are done

Start the server (`cargo run` in your crate) and connect any OPC UA client to `opc.tcp://localhost:4840` (UaExpert, for example). The client gets its Acknowledge, then fails on the next message (OpenSecureChannel): your server answers Bad_TcpMessageTypeInvalid and closes. That is the next step.

## 4. Toward fastua

fastua's connection thread is in [`channel.rs`](../../../crates/fastua/src/channel.rs): [`Connection::hello`](../../../crates/fastua/src/channel.rs#L442) is the same handshake. The differences:

- it reads with **one `recv` per request** into a buffer allocated once, and parses the header in place, instead of two `read_exact` and a `Vec` per message;
- it supports **chunked** messages both ways (a large Read response is cut into chunks of the client's buffer size), with limits on the message size and the number of chunks;
- it can **busy-poll** the socket instead of sleeping in `recv`, for the lowest latency.

[Module 2](../../modules/02-ua-tcp.md) of the main course covers all three.
