# Akshara

[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
![Status](https://img.shields.io/badge/status-experimental-0ea5e9)
![Rust](https://img.shields.io/badge/built%20with-Rust-orange)

Schema-first contract tooling in Rust.

Akshara lets you define your data shape once, then use it to:

- validate JSON payloads (`validate`)
- run semantic, contract-aware comparisons (`diff`)
- generate typed models for Rust and Python (`emit`)
- infer a strict starting schema from sample JSON values (`generate`)

Akshara is available as both a CLI and an importable Rust library.

Akshara is currently experimental and moving quickly toward a broader schema platform.

## Why Akshara

Schema management is usually fragmented across validators, code generation, and ad hoc diff scripts.
Akshara gives you one DSL and one execution model so your contracts, compatibility checks, and generated types stay aligned.

## What You Get Today

- Schema DSL with primitives, objects, lists, maps, optionals, enums, and generics
- Cross-file imports
- Custom semantic diff behavior (`exact`, `approx(n)`, `always_different`, named comparators)
- Strict object validation (unknown fields rejected by default)
- Rust and Python model emission from any root shape expression

Built-in comparators:

- `approx_2dp`
- `approx_3dp`
- `case_insensitive_string`

## Quick Start

### Prerequisites

- Stable Rust toolchain (`rustup`, `cargo`)

### Build

```bash
git clone <your-fork-or-this-repo-url>
cd akshara
cargo build --release
```

Binary path:

```text
target/release/akshara
```

### Validate

```bash
cargo run -- validate \
  --schema examples/schemas/order.shape \
  --shape Order \
  --input examples/data/left.json
```

Expected output:

```text
VALID
```

### Diff

```bash
cargo run -- diff \
  --schema examples/schemas/order.shape \
  --shape Order \
  --left examples/data/left.json \
  --right examples/data/right.json
```

Example output:

```text
DIFF (5 differences)
- $.id: always_different custom type changed: left=101 right=101
- $.attrs.channel: string differs: left="web" right="mobile"
- $.trail.points[0].y: approx_2dp differs (left=2.345 right=2.344)
- $.metadata.trace_id: missing on left; right="abc-123"
- $.event.at: string differs: left="2026-02-20T10:00:00Z" right="2026-02-20T10:01:00Z"
```

### Emit Models

Rust:

```bash
cargo run -- emit \
  --schema examples/schemas/order.shape \
  --shape Order \
  --lang rust
```

Python:

```bash
cargo run -- emit \
  --schema examples/schemas/order.shape \
  --shape Order \
  --lang python
```

Write generated output:

```bash
cargo run -- emit \
  --schema examples/schemas/order.shape \
  --shape Order \
  --lang rust \
  --output ./models.rs
```

### Generate a Schema From Samples

If the input JSON file is a top-level array, Akshara treats each element as a separate sample and infers the most restrictive schema that fits the full set.

```bash
cargo run -- generate \
  --input ./samples.json \
  --name Event
```

Example output:

```shape
shape Event = enum(tag="kind") {
  Cancelled: {
    at: string,
    reason: string,
  },
  Created: {
    actor: string,
    at: string,
  },
}
```

## Schema DSL Snapshot

Top-level statements:

- `import "path.shape"`
- `shape Name<T, ...> = <shape_expr>`
- `custom Name<T, ...> { shape: <shape_expr>, diff: <rule> }`

Example:

```shape
import "common.shape"

shape Address = {
  city: string,
  zip: string,
}

shape Point<T> = {
  x: T,
  y: T,
}

shape OrderEvent = enum(tag="kind") {
  Created: {
    at: string,
    actor: string,
  },
  Cancelled: {
    at: string,
    reason?: string,
  },
}

shape Order = {
  id: UniqueInt,
  amount: ApproxF32,
  customer: {
    name: string,
    vip?: bool,
    address: Address,
  },
  tags: [string],
  attrs: dict<string>,
  event: OrderEvent,
}
```

Behavior notes:

- `?` marks optional object fields
- `optional<T>` allows `null`
- Paths in diagnostics use JSONPath-like notation (`$.field[0]`)
- Root shape supports both named types (`Order`) and expressions (`Payload<f32>`)
- Comments are supported with `#` and `//`

## CLI Reference

```text
akshara validate --schema <FILE> --shape <EXPR> --input <JSON>
akshara diff     --schema <FILE> --shape <EXPR> --left <JSON> --right <JSON>
akshara emit     --schema <FILE> --shape <EXPR> --lang <rust|python> [--output <FILE>]
akshara generate --input <JSON> [--name <ROOT>] [--output <FILE>]
```

## Library Usage

```rust
use akshara::{infer_shape_from_values, render_shape_module};
use serde_json::json;

let samples = vec![
    json!({"kind": "created", "id": 1}),
    json!({"kind": "deleted", "id": 2}),
];

let shape = infer_shape_from_values(&samples);
let schema = render_shape_module("Event", &shape);
```

Exit codes:

- `0`: success (`VALID`, `NO_DIFF`, or successful `emit`)
- `1`: domain-level issues (`INVALID`, `DIFF`)
- `2`: runtime/config/schema/parse failures

## Roadmap

Akshara is evolving toward a complete schema platform with:

- full schema store and registry workflows
- protobuf schema storage and compatibility rules
- first-class versioning and evolution policies
- cross-language diff and validation at scale

## Development

```bash
cargo build
cargo test
cargo run -- --help
```

## Contributing

Contributions are welcome. Useful areas include:

- additional comparators
- richer diff strategies
- more codegen targets
- clearer diagnostics and ergonomics

When contributing:

- add tests for behavior changes
- keep examples and CLI docs in sync
- prefer focused pull requests

## License

Licensed under the [MIT License](LICENSE).
