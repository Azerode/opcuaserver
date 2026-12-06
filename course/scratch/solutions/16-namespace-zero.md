# Solution — Step 16, namespace 0 from the compiled NodeSet

[Statement](../steps/16-namespace-zero.md) · Reference code: fastua's [`ns0.rs`](../../../crates/fastua/src/ns0.rs), [`ns0_ref_types.rs`](../../../crates/fastua/src/ns0_ref_types.rs) (generated), the node model at the top of [`address_space.rs`](../../../crates/fastua/src/address_space.rs), and the generator [`tools/gen_ns0.py`](../../../crates/fastua/tools/gen_ns0.py).

## Solution 16.1 — The node model

[`NodeClass`](../../../crates/fastua/src/address_space.rs#L16) · [`Ref`](../../../crates/fastua/src/address_space.rs#L29) · [`ValueSource`](../../../crates/fastua/src/address_space.rs#L37) · [`NodeKind`](../../../crates/fastua/src/address_space.rs#L51) · [`Node`](../../../crates/fastua/src/address_space.rs#L86) · [`Node::class`](../../../crates/fastua/src/address_space.rs#L98) · [`Node::type_definition`](../../../crates/fastua/src/address_space.rs#L135)

```rust
/// A reference from a node, to another node by index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ref {
    /// Reference type (always a namespace 0 numeric id in this server).
    pub type_id: u32,
    pub forward: bool,
    pub target: u32,
}

impl Node {
    #[inline]
    pub fn class(&self) -> NodeClass {
        match self.kind {
            NodeKind::Object { .. } => NodeClass::Object,
            NodeKind::Variable { .. } => NodeClass::Variable,
            NodeKind::ObjectType { .. } => NodeClass::ObjectType,
            NodeKind::VariableType { .. } => NodeClass::VariableType,
            NodeKind::ReferenceType { .. } => NodeClass::ReferenceType,
            NodeKind::DataType { .. } => NodeClass::DataType,
            NodeKind::Method { .. } => NodeClass::Method,
        }
    }

    pub fn type_definition(&self) -> Option<u32> {
        self.refs.iter().find(|r| r.forward && r.type_id == ids::HAS_TYPE_DEFINITION).map(|r| r.target)
    }
}
```

**How it works:**

- `Ref` is 12 bytes: two `u32` and a `bool`, padded to 4-byte alignment. The reference type is a bare `u32` because every reference type fastua knows is in namespace 0: a `NodeId` there would be 24 bytes and a comparison of enums.
- `ValueSource` says where a variable's value comes from: a constant (`Static`, the nodeset's values), a live cell (`Cell`, step 15), or something computed when read (`CurrentTime`, `ServerStatus`, `Diagnostics`). The Read service matches on it (step 22).
- `NodeKind` is 56 bytes; the largest variant is `Variable` (a 24-byte `NodeId`, an `i32`, a `u8` and a 24-byte `ValueSource`).

**Common mistakes:** a `NodeKind::View` (fastua has no views; the `NodeClass` value exists for masks); storing references as `NodeId`s (step 17 needs indexes).

## Solution 16.2 — Decode one node

[`node`](../../../crates/fastua/src/ns0.rs#L33) · [`opt_text`](../../../crates/fastua/src/ns0.rs#L29)

```rust
fn opt_text(r: &mut Reader) -> DResult<Option<LocalizedText>> {
    Ok(if r.u8()? != 0 { Some(r.localized_text()?) } else { None })
}

fn node(r: &mut Reader) -> DResult<Ns0Node> {
    let id = r.u32()?;
    let class = r.u8()?;
    let browse_name = r.qualified_name()?;
    let display_name = r.localized_text()?;
    let description = opt_text(r)?;
    let kind = match class {
        1 => NodeKind::Object { event_notifier: r.u8()? },
        2 => {
            let data_type = NodeId::ns0(r.u32()?);
            let value_rank = r.i32()?;
            // Only read access is ever granted on standard nodes.
            let _access = r.u8()?;
            let value = if r.u8()? != 0 { r.variant()? } else { Variant::Empty };
            NodeKind::Variable { data_type, value_rank, access: ACCESS_READ, value: ValueSource::Static(value) }
        }
        // Standard methods are executable only where fastua implements them.
        4 => NodeKind::Method { executable: false },
        8 => NodeKind::ObjectType { is_abstract: r.u8()? != 0 },
        16 => {
            let is_abstract = r.u8()? != 0;
            NodeKind::VariableType { is_abstract, data_type: NodeId::ns0(r.u32()?), value_rank: r.i32()? }
        }
        32 => {
            let is_abstract = r.u8()? != 0;
            let symmetric = r.u8()? != 0;
            NodeKind::ReferenceType { is_abstract, symmetric, inverse_name: opt_text(r)? }
        }
        64 => {
            let is_abstract = r.u8()? != 0;
            let definition = if r.u8()? != 0 { Some(Box::new(r.variant()?)) } else { None };
            NodeKind::DataType { is_abstract, definition }
        }
        _ => return Err(DecodeError),
    };
    let n = r.u32()? as usize;
    let mut refs = Vec::with_capacity(n);
    for _ in 0..n {
        let t = r.u32()?;
        let fwd = r.u8()? != 0;
        refs.push((t, fwd, r.u32()?));
    }
    Ok(Ns0Node { id, browse_name, display_name, description, kind, refs })
}
```

**How it works:**

- The format reuses the UA Binary encoding (step 14) for names, texts and values: the generator writes them with the same rules, and the decoder needs no new primitives. That is why a value or a definition can be any Variant, ExtensionObjects included.
- In `NodeKind::ObjectType { is_abstract: r.u8()? != 0 }`, the field expressions are evaluated in the order written: the order of the format.
- `with_capacity(n)` with a `u32` count read from trusted data: the count comes from the file the generator wrote, not from a client; step 14's bounded `length` is not needed here (it would not hurt either).

**Common mistakes:** reading `NodeKind::VariableType`'s fields in a different order than the file (the struct literal's order is the evaluation order: write them in the format's order); forgetting the presence byte of the description.

## Solution 16.3 — The whole table

[`nodes`](../../../crates/fastua/src/ns0.rs#L79)

```rust
static NODESET: &[u8] = include_bytes!("../data/ns0.bin");

pub fn nodes() -> Vec<Ns0Node> {
    let mut r = Reader::new(NODESET);
    let parse = |r: &mut Reader| -> DResult<Vec<Ns0Node>> {
        if r.take(4)? != b"FUA0" {
            return Err(DecodeError);
        }
        let n = r.u32()? as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(node(r)?);
        }
        Ok(out)
    };
    parse(&mut r).expect("data/ns0.bin is generated by tools/gen_ns0.py")
}
```

**How it works:**

- `static NODESET: &[u8]`: the bytes are in the executable's read-only data; `NODESET` is a pointer and a length, no copy at start-up.
- The closure keeps `?` available inside; the single `expect` at the end turns a broken build into a clear panic.
- The four magic bytes guard against decoding a file of another format (or an older version of this one) as garbage.

**Common mistakes:** `static NODESET: [u8; N]` (needs the length written out); calling `nodes()` per request (it allocates 2 MiB: step 17 calls it once per build of the address space).

## Solution 16.4 — The reference type hierarchy

[`ref_type_parent`](../../../crates/fastua/src/ns0.rs#L97) · [`REF_TYPE_PARENT`](../../../crates/fastua/src/ns0_ref_types.rs#L4)

```rust
include!("ns0_ref_types.rs");

#[inline]
pub fn ref_type_parent(t: u32) -> Option<u32> {
    REF_TYPE_PARENT.binary_search_by_key(&t, |&(c, _)| c).ok().map(|i| REF_TYPE_PARENT[i].1)
}
```

**How it works:** 80 entries, sorted by the generator: 7 comparisons at most. Browse with "include subtypes" walks up from a reference's type to the requested base (step 17's `ref_type_matches`), at most 5 levels: about 35 comparisons on a few cache lines, cheaper than a hash map lookup per level.

**Common mistakes:** a `HashMap` built at start-up (slower to look up for this size, and one more thing to initialise).

## When you are done: the answer

A UANodeSet lists references per node, and a reference may appear on either end (or both). The generator writes both directions on every node so that the table is self-contained: whichever node you look at, you see all its references, forward and inverse, as Browse must return them. Step 17 keeps only the **forward** side of each pair from the table and creates both directions itself with its `link(source, type, target)`, which pushes a forward `Ref` on the source and an inverse one on the target. Keeping both sides from the file would link every pair twice.
