# Solution — Step 1, UA Binary encoding: the primitive types

[Statement](../steps/01-binary-encoding.md) · Reference code: [`codec.rs`](../reference/src/codec.rs), first half.

## Solution 1.1 — The crate

`src/lib.rs` declares the module (`pub mod codec;`); the reference solution, after the last step, declares one module per layer: see [`lib.rs`](../reference/src/lib.rs).

## Solution 1.2 — The Writer

[`Writer`](../../../course/scratch/reference/src/codec.rs#L141) · [`Writer::bytes`](../../../course/scratch/reference/src/codec.rs#L199) · [`Writer::array`](../../../course/scratch/reference/src/codec.rs#L225) · [`Writer::patch_u32`](../../../course/scratch/reference/src/codec.rs#L194)

**Approach, step by step:**

1. A struct holding `&mut Vec<u8>`: the caller owns the buffer and can reuse it.
2. One macro for the ten numbers: `to_le_bytes`, then `extend_from_slice`.
3. `bytes` writes the length as an `i32` (-1 for `None`), then the bytes; `str` is `bytes` on `s.as_bytes()`.
4. `array` writes the length, then calls the closure for each element.

```rust
pub struct Writer<'a> {
    pub buf: &'a mut Vec<u8>,
}

macro_rules! write_le {
    ($($name:ident: $t:ty),*) => {$(
        pub fn $name(&mut self, v: $t) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    )*};
}

impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut Vec<u8>) -> Self {
        Writer { buf }
    }
    write_le!(u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);
    pub fn u8(&mut self, v: u8) { self.buf.push(v); }
    pub fn i8(&mut self, v: i8) { self.buf.push(v as u8); }
    pub fn bool(&mut self, v: bool) { self.buf.push(v as u8); }
    pub fn raw(&mut self, b: &[u8]) { self.buf.extend_from_slice(b); }
    pub fn patch_u32(&mut self, at: usize, v: u32) {
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    pub fn bytes(&mut self, b: Option<&[u8]>) {
        match b {
            None => self.i32(-1),
            Some(b) => {
                self.i32(b.len() as i32);
                self.raw(b);
            }
        }
    }
    pub fn str(&mut self, s: Option<&str>) { self.bytes(s.map(str::as_bytes)); }
    pub fn string(&mut self, s: &str) { self.str(Some(s)); }
    pub fn guid(&mut self, g: &[u8; 16]) { self.raw(g); }
    pub fn array<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) {
        self.i32(items.len() as i32);
        for it in items {
            f(self, it);
        }
    }
    // len() and is_empty() return self.buf.len() and self.buf.is_empty().
}
```

**How it works:**

- `to_le_bytes` makes the byte order explicit: the code is right on a big-endian machine too.
- `v as u8` on a `bool` gives exactly 0 or 1.
- `array` takes a closure, so one method writes arrays of anything: `w.array(&names, |w, s| w.string(s))`. The closure receives the writer back (`&mut Self`) because the writer is already borrowed by `array` itself: it cannot be captured.
- `len()` counts the whole buffer, including what was there before the writer was created. Later steps rely on it: a message header is written first, then `patch_u32(4, len)` fills its size.

**Common mistakes:**

- `s.chars().count()` as the string length: wrong for anything outside ASCII (the test with `"é"` and `"Hot水"` catches it).
- `to_be_bytes` (big-endian), or `to_ne_bytes` (native: right on x86 and ARM, wrong in principle).
- Writing a null string as length 0: a client that distinguishes null from empty gets the wrong value.

## Solution 1.3 — The Reader

[`Reader`](../../../course/scratch/reference/src/codec.rs#L27) · [`Reader::take`](../../../course/scratch/reference/src/codec.rs#L60) · [`Reader::length`](../../../course/scratch/reference/src/codec.rs#L89) · [`Reader::str`](../../../course/scratch/reference/src/codec.rs#L110) · [`Reader::array`](../../../course/scratch/reference/src/codec.rs#L130)

**Approach, step by step:**

1. `take` is the only method that touches the slice: check, slice, advance.
2. The numbers take `size_of::<T>()` bytes and convert them; the conversion cannot fail once `take` succeeded (`unwrap` is safe there).
3. `length` turns -1 into `None` and refuses impossible lengths.
4. `bytes`, `str`, `string`, `array` are built on `length` and `take`.

```rust
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        if n > self.remaining() {
            return Err(DecodeError);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn bool(&mut self) -> DResult<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn length(&mut self, min_elem_size: usize) -> DResult<Option<usize>> {
        let n = self.i32()?;
        if n < 0 {
            return Ok(None);
        }
        let n = n as usize;
        if n.saturating_mul(min_elem_size) > self.remaining() {
            return Err(DecodeError);
        }
        Ok(Some(n))
    }

    pub fn bytes(&mut self) -> DResult<Option<&'a [u8]>> {
        match self.length(1)? {
            None => Ok(None),
            Some(n) => self.take(n).map(Some),
        }
    }

    pub fn str(&mut self) -> DResult<Option<&'a str>> {
        match self.bytes()? {
            None => Ok(None),
            Some(b) => std::str::from_utf8(b).map(Some).map_err(|_| DecodeError),
        }
    }

    pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
        let n = self.length(min_size.max(1))?.unwrap_or(0);
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(f(self)?);
        }
        Ok(out)
    }
}
```

**How it works:**

- The lifetime `'a` ties the returned slices to the input buffer, not to the reader: `r.str()` gives a `&'a str` that outlives the call. That is what makes zero-copy decoding possible, and why `take` returns `&'a [u8]`.
- `length` is the guard against hostile lengths. A message that announces 2³¹ - 1 elements of 4 bytes is refused at once because the rest of the buffer is shorter. Only then does `array` call `Vec::with_capacity(n)`, which is now bounded by the size of the message.
- The test with a deep `array(4, ...)` of 1000 elements in 8 bytes checks this: without the check, it would still fail later (on the first missing element), but after allocating.
- `?` propagates `DecodeError` from any read: a decoding function reads like the structure it decodes.

**Common mistakes:**

- Advancing `pos` before checking the bounds: a failed read then moves the reader (the test reads a `u16` after a failed `u32`).
- `n * min_elem_size` without `saturating_mul`: an overflow on 32-bit targets lets a huge length through.
- `String::from_utf8_lossy`: it accepts invalid UTF-8 and changes the data; the specification requires valid UTF-8, so refuse it.
- `self.buf[self.pos..self.pos + n]` without the check: a panic, so a remote crash.

## In fastua

The same functions, with zero-copy fast paths: [`Reader::take`](../../../crates/fastua/src/codec.rs#L111), [`Reader::length`](../../../crates/fastua/src/codec.rs#L156), [`Reader::str`](../../../crates/fastua/src/codec.rs#L179), [`Writer::bytes`](../../../crates/fastua/src/codec.rs#L549). [Module 1](../../modules/01-binary-encoding.md) of the main course explains them.
