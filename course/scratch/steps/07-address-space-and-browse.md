# Step 7 — The address space and Browse

Everything a server exposes is a **node** in its **address space**: objects (folders, devices), variables (values), and the types that describe them. Nodes are linked by typed **references** (Organizes, HasComponent, HasTypeDefinition...), and a client discovers the address space by following them with **Browse**, starting from the Root folder. In this step you build a small address space (the standard folders, the Server object, a Demo folder with five variables) and the two View services, Browse and BrowseNext.

| | |
|---|---|
| **Specification** | [Part 3 §4 and §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) (nodes, node classes, references), [Part 3 §7](https://reference.opcfoundation.org/Core/Part3/v105/docs/7) (standard reference types), [Part 4 §5.8.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.8.2) (Browse), [§5.8.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.8.3) (BrowseNext), [§7.30](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.30) (ReferenceDescription), [Part 5 §8](https://reference.opcfoundation.org/Core/Part5/v105/docs/8) (standard objects) |
| **You write** | `src/address_space.rs`, `src/services/view.rs`; the address space in `Shared`; continuation points in `Session` |
| **Tests** | [`tests/step07.rs`](../tests/step07.rs) · `cargo course scratch check 7` |
| **Solution** | [solutions/07-address-space-and-browse.md](../solutions/07-address-space-and-browse.md) |
| **Prerequisite** | step 6 |

## What you build

A client browses Root → Objects → Demo and Server, and sees each reference with its type, direction, target, names, node class and type definition. It filters by direction, reference type (with or without subtypes) and node class, and pages long results with continuation points.

## Learning goals

- model nodes and references so that both directions can be browsed;
- follow the HasSubtype hierarchy to answer "is this reference a kind of HierarchicalReferences?";
- implement paging with server-side state that the client releases or that expires with the session.

## 1. What the specification says

### 1.1 Nodes and references

Each node has a **NodeId**, a **NodeClass** (Object 1, Variable 2, Method 4, ObjectType 8, VariableType 16, ReferenceType 32, DataType 64, View 128: one bit each, so a client can filter with a mask), a **BrowseName** (QualifiedName) and a **DisplayName** (LocalizedText). Variables also have a Value, a DataType, a ValueRank and access rights (steps 8 and 9).

A reference has a **type** (itself a node, of class ReferenceType), a source and a target. It can be followed **forward** (from source to target) or **inverse**. A server must answer Browse in both directions, so the simplest model stores each reference twice: forward in the source node, inverse in the target node.

The reference types form a tree through **HasSubtype** references ([Part 3 §7](https://reference.opcfoundation.org/Core/Part3/v105/docs/7)):

```
References (31)
├── HierarchicalReferences (33)
│   ├── HasChild (34)
│   │   ├── Aggregates (44)
│   │   │   ├── HasComponent (47)
│   │   │   └── HasProperty (46)
│   │   └── HasSubtype (45)
│   └── Organizes (35)
└── NonHierarchicalReferences (32)
    └── HasTypeDefinition (40)
```

A client that asks for HierarchicalReferences *with subtypes* gets Organizes, HasComponent, HasProperty and HasSubtype references.

### 1.2 The nodes to build

Namespace 0 belongs to the specification: its ids are fixed ([NodeIds.csv](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/NodeIds.csv)). Namespace 1 is yours.

```
Root (84, FolderType)
├─ Organizes → Objects (85, FolderType)
│              ├─ Organizes → Server (2253, ServerType 2004)
│              │              ├─ HasProperty → ServerArray (2254)       String[] = [your application URI]
│              │              ├─ HasProperty → NamespaceArray (2255)    String[] = ["http://opcfoundation.org/UA/", "urn:miniua:demo"]
│              │              └─ HasComponent → ServerStatus (2256, ServerStatusType 2138)
│              │                                ├─ StartTime (2257)    DateTime
│              │                                ├─ CurrentTime (2258)  DateTime
│              │                                └─ State (2259)        ServerState (852), 0 = Running
│              └─ Organizes → Demo (ns=1;s=Demo, FolderType)
│                             └─ HasComponent → ns=1;s=Demo.Setpoint (Double 20.0), Demo.Count (Int32 0),
│                                                Demo.Message (String "hello"), Demo.Temperatures (Double[] 20.5, 21.0, 19.8),
│                                                Demo.SerialNumber (String "MINI-0001", read-only)
├─ Organizes → Types (86) → ObjectTypes (88), VariableTypes (89), DataTypes (90), ReferenceTypes (91)
└─ Organizes → Views (87)
```

- Every object and variable has a **HasTypeDefinition** reference: FolderType (61) for folders, BaseDataVariableType (63) for plain variables, PropertyType (68) for properties.
- The type nodes themselves must exist, so that Browse can check a reference type and follow HasSubtype: the reference types of § 1.1, BaseObjectType (58) → FolderType, ServerType; BaseVariableType (62) → BaseDataVariableType, PropertyType, ServerStatusType; BaseDataType (24) → Boolean (1), Int32 (6), UInt32 (7), Double (11), String (12), DateTime (13), ServerState (852), ServerStatusDataType (862). Each type folder organizes the top of its tree.
- The demo variables are writable at step 9 except SerialNumber: store a flag now.

### 1.3 Browse (request 527, response 530)

The request: View (ViewDescription: ViewId NodeId, Timestamp DateTime, ViewVersion UInt32), RequestedMaxReferencesPerNode (UInt32, 0 = no limit), NodesToBrowse (array of BrowseDescription):

```
NodeId | BrowseDirection (UInt32: 0 Forward, 1 Inverse, 2 Both) | ReferenceTypeId (NodeId, null = all)
IncludeSubtypes (Boolean) | NodeClassMask (UInt32, 0 = all) | ResultMask (UInt32)
```

The response: Results (array of BrowseResult: StatusCode, ContinuationPoint ByteString, References array of ReferenceDescription), DiagnosticInfos (empty).

A **ReferenceDescription** is: ReferenceTypeId (NodeId), IsForward (Boolean), NodeId (ExpandedNodeId of the target), BrowseName, DisplayName, NodeClass (UInt32), TypeDefinition (ExpandedNodeId). The **ResultMask** says which fields the client wants (1 type, 2 direction, 4 class, 8 browse name, 16 display name, 32 type definition); the others are sent null or zero. The target NodeId is always sent.

Errors: one per node, in its BrowseResult: Bad_NodeIdUnknown (`0x80340000`), Bad_BrowseDirectionInvalid (`0x804D0000`), Bad_ReferenceTypeIdInvalid (`0x804C0000`). For the whole request (a ServiceFault): Bad_ViewIdUnknown (`0x806B0000`) for any view but the null one, Bad_NothingToDo (`0x800F0000`) for an empty list.

### 1.4 Continuation points and BrowseNext (request 533, response 536)

When a node has more references than RequestedMaxReferencesPerNode, the server returns that many and a **continuation point**: an opaque ByteString naming the rest, kept in the session. BrowseNext takes ReleaseContinuationPoints (Boolean) and ContinuationPoints (array of ByteString), and returns one BrowseResult per point: the next page (and a new point if more remain), or, when releasing, Good and nothing.

- A point is used once: after BrowseNext it is gone (a new one may be returned).
- An unknown point: Bad_ContinuationPointInvalid (`0x804A0000`) in its result.
- A server keeps a limited number per session; when they are all used, Bad_NoContinuationPoints (`0x804B0000`).

## 2. The public items

None new. The tests use the fastua client's `browse` and `browse_next`, and hand-written requests.

## 3. Tasks

### Task 7.1 — Nodes and references ★★☆

**How to proceed:** in `src/address_space.rs`, a `NodeClass` enum with the values of § 1.1 as discriminants; `Reference { type_id: u32, target: NodeId, forward: bool }` (every reference type is in namespace 0); `Variable { value: DataValue, data_type: NodeId, value_rank: i32, writable: bool }`; `Node { id, class, browse_name, display_name, references, variable: Option<Variable> }`; `AddressSpace { nodes: HashMap<NodeId, Node> }` with `get`, `get_mut`, `add` and `add_reference(source, type_id, target)` that stores the reference at both ends.

**Pitfalls:** `NodeId` must implement `Hash` and `Eq` to be a `HashMap` key (derive them). The BrowseName of a node takes the namespace of its NodeId.

### Task 7.2 — Subtypes ★★☆

`is_subtype(ty, base)`: true if `ty == base`, or if following the inverse HasSubtype reference of `ty` upward reaches `base`.

**Pitfalls:** a type is a subtype of itself. A loop in the tree would never end: with a tree you build yourself, a loop is a bug, but bound the walk if you want to be safe.

### Task 7.3 — Build the demo ★★☆

`AddressSpace::demo(config, start_time)` builds the nodes of § 1.2. Write small helpers first (`object(id, name, parent, ref_type, type_def)`, `variable(...)`, `subtype(id, class, name, parent)`), then the three parts: types, Server, Demo. Keep it in `Shared` as `space: RwLock<AddressSpace>`: from step 9 clients write to it from several connections.

### Task 7.4 — Browse ★★★

**How to proceed:**

1. Read the request. Refuse a non-null view and an empty list.
2. Take the read lock once and compute every node's result: `browse_node(space, description) -> Result<Vec<RefDesc>, u32>`. For each reference of the node, keep it if its direction, its type (exact or with subtypes, or any if the type is null) and the class of its target (the mask) pass; then build the ReferenceDescription with the result mask.
3. Release the lock, then write the results, paging each one (task 7.5).

**Pitfalls:**

- the class mask filters on the **target**'s class, not the source's;
- `IsForward` is sent as true only if the mask asks for it (bit 2);
- the minimum size of a BrowseDescription on the wire is 17 bytes (a 2-byte NodeId, 4, 2, 1, 4, 4): use it as the element size of `r.array`, or a valid request will be refused.

### Task 7.5 — Continuation points ★★★

**How to proceed:** a `ContinuationPoint { id: Vec<u8>, max: usize, rest: Vec<RefDesc> }`, a `Vec` of them in the `Session`. `page(conn, s, refs, max)`: if `max` is 0 or `refs` fits, return everything; else, if the session already holds 5 points, Bad_NoContinuationPoints; else split, store the rest under a random 8-byte id, return the first `max` and the id. Then `browse_next`: for each id, find and **remove** the point; if releasing, answer Good; else page its rest again with its `max`.

**Pitfalls:** browse the node *once*: a continuation point holds the remaining references, not the position in a list that could change between calls.

### Validate

```sh
cargo course scratch check 7
```

### When you are done

UaExpert's address space panel shows Objects, Server and Demo; expand them. Its attributes panel stays empty: Read is step 8.

## 4. Toward fastua

fastua loads all of namespace 0 (thousands of nodes generated from the specification's NodeSet, [`build_ns0`](../../../crates/fastua/src/address_space.rs#L498)) plus nodes from a configuration file, and stores them in a flat, index-based [`AddressSpace`](../../../crates/fastua/src/address_space.rs#L179) where references are integer indexes rather than NodeIds. Its Browse ([`browse`](../../../crates/fastua/src/services/view.rs#L140), [`browse_one`](../../../crates/fastua/src/services/view.rs#L91)) supports views and precomputes the subtype sets. Main course: [module 3](../../modules/03-address-space.md) and [module 6](../../modules/06-attribute-and-view.md).
