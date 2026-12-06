# fastua documentation

fastua is an OPC UA server written from scratch in Rust, built for the lowest possible latency and a minimal footprint. This documentation explains **what** each feature does (functional view), **how** it is built (technical view) and **which part of the OPC UA specification** it implements.

## Where to start

| You want to… | Read |
|---|---|
| Understand OPC UA and the vocabulary used here | [Glossary and OPC UA primer](glossary.md) |
| Run the server and describe your variables | [Configuration and operation](configuration.md) |
| Run it on Windows, as a Windows service | [Windows and the Windows service](windows-service.md) |
| Understand how the server is built | [Architecture](architecture.md) |
| Secure the traffic, manage certificates and users | [Security](security.md) |
| Know what fastua implements of the specification | [Conformance and tests](conformance.md) and the map below |
| See what the CI checks besides the tests (coverage, security, performance) | [Quality checks](quality.md) |
| See the performance numbers and where they come from | [Performance](performance.md) |
| Measure over a real network, over hours, or with limited CPU and memory | [Load testing](load-testing.md) |
| Learn by rebuilding the server, with exercises checked by the tests | [Course](../course/README.md) |
| Build your own OPC UA server from an empty project, step by step | [From scratch](../course/scratch/README.md) |

## Contents

1. [Glossary and OPC UA primer](glossary.md)
2. [Architecture](architecture.md): threads, path of a request, code layout
3. [Configuration and operation](configuration.md): namespace files, hot reload, options, Docker
   - [Windows and the Windows service](windows-service.md): build, install, logs, differences with Linux
4. [Transports and encodings](transport.md): UA TCP, SecureChannel, HTTPS, JSON
5. [Security](security.md): RSA and ECC policies, PKI, user authentication
6. [Address space](address-space.md): namespace 0, Server object, diagnostics
7. [Services](services.md): Discovery, Session, View, Attribute, Method
8. [Subscriptions](subscriptions.md): Subscriptions and MonitoredItems
9. [Events](events.md): EventFilter, auditing, server events
10. [History](history.md): HistoryRead, HistoryUpdate, persistence
11. [Aggregates](aggregates.md): the 37 functions of Part 13
12. [Alarms and conditions](alarms.md): limit and off-normal alarms, acknowledgement, shelving, dialogs
13. [Performance](performance.md): measurements, techniques, rejected experiments
    - [Load testing](load-testing.md): two-machine network benchmark, endurance (soak), constrained CPU and memory
14. [Conformance and tests](conformance.md): profiles, interoperability tests, what is not covered
15. [Quality checks](quality.md): code coverage, security checks, performance regressions

## Map of the specification

The OPC UA specification is published by the OPC Foundation as **OPC 10000-x** (adopted by the IEC as **IEC 62541-x**). Each "Part" covers one topic. Links in this documentation point to version **1.05** online at [reference.opcfoundation.org](https://reference.opcfoundation.org/), free to read.

| Part | Topic | What fastua implements | Page |
|---|---|---|---|
| [Part 1](https://reference.opcfoundation.org/Core/Part1/v105/docs/) | Overview and concepts | The basis of everything else | [Glossary](glossary.md) |
| [Part 2](https://reference.opcfoundation.org/specs/OPC-10000-2/full) | Security model | SecureChannel, application and user authentication | [Security](security.md) |
| [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) | Address space model | Nodes, attributes, references, types | [Address space](address-space.md) |
| [Part 4](https://reference.opcfoundation.org/Core/Part4/v105/docs/) | Services | Discovery, SecureChannel, Session, View, Attribute, Method, MonitoredItem, Subscription | [Services](services.md), [Subscriptions](subscriptions.md) |
| [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) | Information model (namespace 0) | The 5 477 standard nodes, Server object, diagnostics | [Address space](address-space.md) |
| [Part 6](https://reference.opcfoundation.org/Core/Part6/v105/docs/) | Mappings (encodings, transports, security) | UA Binary, UA JSON, UA TCP, UA Secure Conversation, HTTPS, ECC | [Transports](transport.md), [Security](security.md) |
| [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) | Profiles | "Standard 2017 UA Server" profile announced (self-assessed) | [Conformance](conformance.md) |
| [Part 8](https://reference.opcfoundation.org/Core/Part8/v105/docs/) | Data Access | AnalogItemType, EURange, percent deadband | [Configuration](configuration.md), [Subscriptions](subscriptions.md) |
| [Part 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) | Alarms and conditions | Exclusive limit alarms, OffNormal, dialogs, shelving, branches | [Alarms](alarms.md) |
| [Part 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) | Historical access | Value and event history, HistoryUpdate | [History](history.md) |
| [Part 12](https://reference.opcfoundation.org/GDS/v105/docs/) | Discovery and global services | Certificate store layout (Annex F) | [Security](security.md) |
| [Part 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/) | Aggregates | 37 aggregate functions, AggregateFilter | [Aggregates](aggregates.md) |
| Part 14 | PubSub | Not implemented | [Conformance](conformance.md) |

## Conventions

- Section references are written **Part N §x.y** and refer to version 1.05. Code comments sometimes quote the 1.04 numbering (for example Part 4 §5.12 for MonitoredItems, which became §5.13 in 1.05): the content is the same.
- Every feature page follows the same outline: **In short** (what it is for), **What the specification says**, **Usage**, **How it works**, **Limits**, **Tests**.
- Source files mentioned live in [`crates/fastua/src`](../crates/fastua/src).
