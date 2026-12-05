# Solution — Step 3, UA TCP

[Statement](../steps/03-ua-tcp.md) · Reference code: [`transport.rs`](../reference/src/transport.rs), [`server.rs`](../reference/src/server.rs), [`connection.rs`](../reference/src/connection.rs), [`main.rs`](../reference/src/main.rs).

The reference files are the state after step 12: `Config` and `Shared` have more fields, and the connection loop handles OPN, MSG and CLO. The code below is the state after step 3.

## Solution 3.1 — Status codes

[`status`](../../../course/scratch/reference/src/types.rs#L150): one `pub const` per code. Naming them after the specification (`BAD_TCP_MESSAGE_TYPE_INVALID` for Bad_TcpMessageTypeInvalid) lets you search the specification for any code you meet.

## Solution 3.2 — Reading a message

[`Frame`](../../../course/scratch/reference/src/transport.rs#L20) · [`Fatal`](../../../course/scratch/reference/src/transport.rs#L29) · [`read_frame`](../../../course/scratch/reference/src/transport.rs#L48)

**Approach, step by step:** one error type for "why the connection ends", then a function that reads one complete message and checks its size before allocating.

```rust
pub enum Fatal {
    Io(io::Error),
    Protocol(u32, &'static str),
}

impl From<io::Error> for Fatal {
    fn from(e: io::Error) -> Self { Fatal::Io(e) }
}

impl From<DecodeError> for Fatal {
    fn from(_: DecodeError) -> Self {
        Fatal::Protocol(status::BAD_DECODING_ERROR, "malformed message")
    }
}

pub fn read_frame(stream: &mut impl Read, max: u32) -> Result<Frame, Fatal> {
    let mut hdr = [0u8; 8];
    stream.read_exact(&mut hdr)?;
    let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if size < 8 {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "message too small"));
    }
    if size > max {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TOO_LARGE, "message larger than the receive buffer"));
    }
    let mut body = vec![0u8; size as usize - 8];
    stream.read_exact(&mut body)?;
    Ok(Frame { kind: [hdr[0], hdr[1], hdr[2]], chunk: hdr[3], body })
}
```

**How it works:**

- `impl Read` instead of `TcpStream` makes the function testable on a `&[u8]` (slices implement `Read`).
- The two `From` implementations are what lets every decoding function below use `?` and still end in the right kind of error: a short message from a client is a protocol error (`Bad_DecodingError`), a closed socket is not.
- The size check comes before `vec![0u8; ...]`: the allocation is bounded by the negotiated buffer size.

**Common mistakes:** `stream.read(&mut hdr)` instead of `read_exact`: `read` may return fewer bytes than asked, and the header is then garbage. Also, `size - 8` before checking `size >= 8` underflows.

## Solution 3.3 — Hello, Acknowledge, Error

[`Hello::decode`](../../../course/scratch/reference/src/transport.rs#L76) · [`Limits::negotiate`](../../../course/scratch/reference/src/transport.rs#L107) · [`acknowledge`](../../../course/scratch/reference/src/transport.rs#L115) · [`error`](../../../course/scratch/reference/src/transport.rs#L129)

```rust
pub fn decode(body: &[u8]) -> Result<Hello, Fatal> {
    let mut r = Reader::new(body);
    let h = Hello {
        version: r.u32()?,
        receive_buffer: r.u32()?,
        send_buffer: r.u32()?,
        max_message_size: r.u32()?,
        max_chunk_count: r.u32()?,
        endpoint_url: r.string()?,
    };
    if h.endpoint_url.len() > MAX_URL_LEN {
        return Err(Fatal::Protocol(status::BAD_TCP_ENDPOINT_URL_INVALID, "endpoint URL too long"));
    }
    if h.receive_buffer < MIN_BUFFER || h.send_buffer < MIN_BUFFER {
        return Err(Fatal::Protocol(status::BAD_TCP_INTERNAL_ERROR, "buffer size below 8192"));
    }
    Ok(h)
}

pub fn negotiate(h: &Hello) -> Limits {
    Limits { send_buffer: BUFFER_SIZE.min(h.receive_buffer), receive_buffer: BUFFER_SIZE.min(h.send_buffer) }
}

pub fn acknowledge(limits: Limits) -> Vec<u8> {
    let mut buf = Vec::with_capacity(28);
    let mut w = Writer::new(&mut buf);
    w.raw(b"ACKF");
    w.u32(28);
    w.u32(PROTOCOL_VERSION);
    w.u32(limits.receive_buffer);
    w.u32(limits.send_buffer);
    w.u32(limits.receive_buffer); // max message size: one chunk
    w.u32(1);                     // max chunk count
    buf
}
```

**How it works:**

- The struct literal reads the fields in the order they are written: Rust evaluates the fields of a struct expression in source order, so this is the wire order.
- The client's names are from its point of view: its *receive* size bounds what we *send*. `negotiate` is the only place where the crossing happens.
- The protocol version is not checked: a client of a later version is accepted, and our ACK says 0 (§7.1.2.3 lets the client decide whether it can talk version 0).
- `error()` writes a placeholder size and patches it, because the reason string has a variable length.

**Common mistakes:** checking the buffer sizes before the URL (both errors are right, but the test of a long URL expects Bad_TcpEndpointUrlInvalid); announcing a MaxChunkCount of 0 (no limit) when the server cannot reassemble chunks.

## Solution 3.4 — The server and its connections

[`Server::new`](../../../course/scratch/reference/src/server.rs#L86) · [`Server::serve`](../../../course/scratch/reference/src/server.rs#L107) · [`Connection::run`](../../../course/scratch/reference/src/connection.rs#L41) · [`Connection::handshake`](../../../course/scratch/reference/src/connection.rs#L64)

**Approach, step by step:** shared state behind an `Arc`, one thread per accepted stream, and a `run` method that turns the result of the connection into an Error message when it is a protocol error.

```rust
pub fn serve(self, listener: TcpListener) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let shared = self.shared.clone();
        std::thread::spawn(move || Connection::new(stream, shared).run());
    }
}

pub fn run(mut self) {
    if let Err(Fatal::Protocol(code, reason)) = self.serve() {
        transport::send_error(&mut self.stream, code, reason);
    }
}

fn serve(&mut self) -> Result<(), Fatal> {
    self.handshake()?;
    loop {
        let frame = read_frame(&mut self.stream, self.limits.receive_buffer)?;
        match &frame.kind {
            // Step 4: b"OPN", b"MSG", b"CLO".
            _ => return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "unexpected message type")),
        }
    }
}

fn handshake(&mut self) -> Result<(), Fatal> {
    let frame = read_frame(&mut self.stream, MIN_BUFFER)?;
    if &frame.kind != b"HEL" || frame.chunk != b'F' {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "expected a Hello"));
    }
    let hello = Hello::decode(&frame.body)?;
    self.limits = Limits::negotiate(&hello);
    self.stream.write_all(&acknowledge(self.limits))?;
    Ok(())
}
```

**How it works:**

- `move` gives the thread its own stream and its own clone of the `Arc`; nothing is shared but the read-only configuration (for now).
- `run` consumes the connection: when it returns, the stream is dropped and the socket closed. That is how the tests see the end of the connection after the Error message.
- `serve` returns `Result`, so every check is a `?` or an early `return Err`; `run` is the single place that decides what to send.
- A second Hello falls in the "unexpected message type" arm, as the specification requires.

**Common mistakes:** handling the connection in the accept loop itself (one client blocks all others: the test with an idle connection fails); sending the Error after the stream was dropped; using `unwrap()` on socket errors, which kills the thread with a panic message for every client that disconnects.

## Solution 3.5 — The binary

[`main`](../../../course/scratch/reference/src/main.rs#L7): parses `--port` (and, from step 11, `--cert`, `--key`, `--user`), builds the `Config` and serves. A server with its own `main` and a library under it is the usual Rust layout: the tests use the library, the binary is a thin wrapper.

## In fastua

[`Server::serve`](../../../crates/fastua/src/server.rs#L763) accepts and spawns like yours; [`Connection::serve`](../../../crates/fastua/src/channel.rs#L419) and [`Connection::hello`](../../../crates/fastua/src/channel.rs#L442) are the same handshake, and [`Connection::read_chunk`](../../../crates/fastua/src/channel.rs#L392) the same checks on a buffer read once. [Module 2](../../modules/02-ua-tcp.md) of the main course.
