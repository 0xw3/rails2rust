# Agent Guide — `rails2rust`

This file instructs coding agents working in this repository (`rails2rust`).

## Scope & Philosophy

`rails2rust` is a focused toolkit and playbook for keeping Rails 8 for product/CRUD/ActiveRecord logic while extracting only heavy 24/7 I/O loops to Rust beside PostgreSQL. It is **not** a whole-app Rails-to-Rust converter.

What lives in the workspace today:
- [`crates/rails-solid-cable`](crates/rails-solid-cable/src/lib.rs) — direct PostgreSQL publisher for unencrypted Solid Cable 4.1.0, race-free PostgreSQL `LISTEN`/`NOTIFY` [`Wakeups`](crates/rails-solid-cable/src/wakeups.rs), shared Ruby/Rust session [`AdvisoryLease`](crates/rails-solid-cable/src/lease.rs), and [`text.rs`](crates/rails-solid-cable/src/text.rs) UTF-8/NUL helpers.
- [`crates/rails-bridge-hmac`](crates/rails-bridge-hmac/src/lib.rs) — query-free `POST` request signer paired with the bounded, transactionally deduplicated Rails receiver in [`examples/rails8-sidecar/bridge.rb`](examples/rails8-sidecar/bridge.rb).
- [`examples/rails8-sidecar`](examples/rails8-sidecar/README.md) — self-contained Rails 8.1.4.1 + Solid Cable 4.1.0 + PostgreSQL 18.7 contract suite (`verify.rb`, multi-stage `Dockerfile`, POSIX `bin/publish` rollback wrapper).
- [`skills/rails2rust/SKILL.md`](skills/rails2rust/SKILL.md) — operational migration rules and pre-cutover checklist.

Read [README.md](README.md), [ARCHITECTURE.md](ARCHITECTURE.md), [ROADMAP.md](ROADMAP.md), and [skills/rails2rust/SKILL.md](skills/rails2rust/SKILL.md) before changing APIs or scope.

## Repository Rules

1. **Remote actions:** Never create remotes or push until the maintainer explicitly asks.
2. **Strict OSS hygiene (mandatory):**
   - Never reference, inspect, import, or copy proprietary or private codebases into this repository.
   - All examples, fixtures, schemas, routes, and benchmarks must be synthetic or from public open-source Rails repositories.
   - **Never bypass configured git hooks (`--no-verify`).**
3. **No speculative abstractions:** Do not add crates, frameworks, or roadmap promises without a concrete Rails + Rust boundary problem and an automated test against a real Rails runtime.

## Verification & Engineering Standards

- **Run the contract suite on every code change:**
  - `bin/verify` — runs `bundle check`, `cargo fmt --all --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings`, `cargo test --workspace --locked`, and the full Rails + PostgreSQL 18.7 contract suite against a disposable Docker PostgreSQL instance.
  - `bin/verify --docker` — builds the multi-stage Docker image containing both Ruby and Rust writers and executes the same contract suite inside an isolated container network (`--network none`).
- **Verify against live Ruby/Rails:** Every shared hash, signature, lock key, and encoding contract must be tested against actual Ruby/Rails output rather than assumed from documentation.
- **Safety & honesty:** Keep crates `#![forbid(unsafe_code)]`. Document failure modes (such as Solid Cable out-of-order commit skips and silent network partitions on advisory locks) alongside wins, and never publish unmeasured performance claims.
