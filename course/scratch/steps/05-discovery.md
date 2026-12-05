# Step 5 — Discovery: GetEndpoints and FindServers

A client that knows only a URL first asks the server how to talk to it: which **endpoints** it offers (a URL with a security policy, a security mode and the kinds of user identity it accepts), and who it is (its **ApplicationDescription**). These are the discovery services: the only services a client may call without a session. With them, a generic client such as UaExpert can list your server and pick an endpoint.

| | |
|---|---|
| **Specification** | [Part 4 §5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.4) (Discovery service set), [§7.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.2) (ApplicationDescription), [§7.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.14) (EndpointDescription), [§7.42](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.42) (UserTokenPolicy) |
| **You write** | `src/services/discovery.rs`; the dispatch in `src/services/mod.rs`; the application fields of `Config` |
| **Tests** | [`tests/step05.rs`](../tests/step05.rs) · `cargo course scratch check 5` |
| **Solution** | [solutions/05-discovery.md](../solutions/05-discovery.md) |
| **Prerequisite** | step 4 |

## What you build

GetEndpoints returns one endpoint: your URL, SecurityPolicy None, mode None, an anonymous user token policy, the UA TCP transport. FindServers returns the description of your server. A request that does not decode gets a ServiceFault with Bad_DecodingError.

## Learning goals

- dispatch a request on its type id, and turn every error of a service into a ServiceFault;
- write nested structures and arrays of structures;
- know what a client needs from an endpoint before it can connect.

## 1. What the specification says

### 1.1 ApplicationDescription

Every OPC UA application (server or client) describes itself with:

```
ApplicationUri (String)       a unique id, usually "urn:host:product"
ProductUri (String)           the product, the same for every installation
ApplicationName (LocalizedText)
ApplicationType (UInt32)      0 Server, 1 Client, 2 ClientAndServer, 3 DiscoveryServer
GatewayServerUri (String)     null
DiscoveryProfileUri (String)  null
DiscoveryUrls (array of String)  where to reach it: your endpoint URL
```

The ApplicationUri matters beyond discovery: with security (step 11), it must match the URI in the server's certificate.

### 1.2 EndpointDescription

```
EndpointUrl (String)
Server (ApplicationDescription)
ServerCertificate (ByteString)     null without security
SecurityMode (UInt32)              1 None, 2 Sign, 3 SignAndEncrypt
SecurityPolicyUri (String)
UserIdentityTokens (array of UserTokenPolicy)
TransportProfileUri (String)       "http://opcfoundation.org/UA-Profile/Transport/uatcp-uasc-uabinary"
SecurityLevel (Byte)               higher = more secure, so clients can pick the best
```

A **UserTokenPolicy** is: PolicyId (String, chosen by the server, sent back by the client in ActivateSession), TokenType (UInt32: 0 Anonymous, 1 UserName, 2 Certificate, 3 IssuedToken), IssuedTokenType, IssuerEndpointUrl and SecurityPolicyUri (three Strings, null for now).

### 1.3 The two services

- **GetEndpoints** (request 428, response 431): EndpointUrl (String), LocaleIds (array of String), ProfileUris (array of String). Response: an array of EndpointDescription. A server may filter on the profile URIs; with a single transport, returning everything is correct.
- **FindServers** (request 422, response 425): EndpointUrl, LocaleIds, ServerUris (array of String). Response: an array of ApplicationDescription. A plain server returns itself, unless ServerUris is not empty and does not contain its ApplicationUri: then an empty array.

## 2. The public items

`Config` gains two public fields, both with defaults in `Config::new`: `application_uri: String` (`"urn:miniua:server"`) and `application_name: String` (`"miniua"`). The tests set them and expect them back from FindServers.

## 3. Tasks

### Task 5.1 — Dispatch ★★☆

**Why it matters:** every later step adds services. A dispatch that turns errors into faults in one place keeps each service short: it decodes, works, writes, and returns `Err(code)` on any failure.

**Before you start:** add the ids 422, 425, 428, 431 to `ids`.

**How to proceed:**

1. In `services/mod.rs`, write `begin(w, response_id, hdr)`: it writes the NodeId of the response and a good ResponseHeader. Every service calls it once it knows it will succeed.
2. Give every service the same signature: `fn(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32>`, where `Reply` is an enum with one variant `Now` for now (step 10 adds `Later`).
3. Implement `From<DecodeError> for u32` (Bad_DecodingError), so a service can use `?` on its reads.
4. In `handle`, write the response into a fresh buffer, `match` on the type id, and on `Err(code)` throw the buffer away and return `service_fault(hdr.handle, code)`.

**Pitfalls:** if a service wrote half a response before failing, that half must not be sent: the fault replaces the whole buffer.

### Task 5.2 — GetEndpoints ★★☆

**How to proceed:** in `src/services/discovery.rs`, write `write_application_description(w, server)`, then `write_endpoints(w, server)` (an array with one element for now), then `get_endpoints`: read the three request fields (arrays of strings: `r.array(max, |r| r.str())`), `begin`, `write_endpoints`.

**Pitfalls:**

- the endpoint must offer at least one user token policy, or no client can activate a session (step 6). Give the anonymous one a non-empty PolicyId, such as `"anonymous"`;
- the endpoint URL a client sees must be one it can reach: the tests build `Config` with the real listening address.

### Task 5.3 — FindServers ★☆☆

Read the request, `begin`, and write an array of zero or one ApplicationDescription, as § 1.3 says.

### Validate

```sh
cargo course scratch check 5
```

### When you are done

In UaExpert, add a server with your `opc.tcp://` URL: it lists one endpoint, "None - None". Connecting still fails, at CreateSession: that is step 6.

## 4. Toward fastua

fastua builds the same descriptions in [`Server::write_endpoints`](../../../crates/fastua/src/server.rs#L578) and [`write_application_description`](../../../crates/fastua/src/server.rs#L396), for several policies (RSA and ECC), user token policies for user names and certificates, and the discovery URLs of HTTPS too. Its services are [`get_endpoints`](../../../crates/fastua/src/services/discovery.rs#L8) and [`find_servers`](../../../crates/fastua/src/services/discovery.rs#L25); its dispatch, with the session gate of step 6, is in [`services/mod.rs`](../../../crates/fastua/src/services/mod.rs). Main course: [module 5](../../modules/05-sessions.md).
