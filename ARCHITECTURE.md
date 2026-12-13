# Architecture

`rails2rust` focuses on one high-ROI hybrid boundary: running a low-memory Rust sidecar beside a Rails 8 + PostgreSQL application for always-on I/O loops, while keeping HTTP screens, ActiveRecord callbacks, and domain transactions in Rails.

[The runnable lab](examples/rails8-sidecar/README.md) verifies every boundary contract below against live Rails 8.1.4.1, Solid Cable 4.1.0, and PostgreSQL 18.7.

## Core principles

0. **Fix Rails + PostgreSQL before writing Rust.** Check slow endpoints and jobs for missing indexes, scattered chronological heap reads, N+1 queries, PostgreSQL memory/JIT settings, Puma concurrency, or Solid Queue polling intervals first. Reach for Rust only where Ruby's runtime overhead (always-on RSS memory, GVL contention, GC churn) is the proven bottleneck.
1. **Keep domain invariants in Rails.** Do not duplicate complex ActiveRecord callbacks, validations, or multi-table state machines in Rust. Split at the frequency boundary: Rust owns the noisy I/O loop; Rails owns rare state transitions.
2. **Verify every contract against live Ruby and PostgreSQL.** Shared hashes, HMAC signatures, lock keys, UTF-8/NUL handling, and Solid Cable rows must be proved against the actual Rails runtime — never guessed from docs.
3. **Ship with a fast Ruby rollback.** Keep the Ruby writer in the same Docker image behind a shell `exec` switch until the Rust binary is proven under real load.

## Hybrid sidecar topology

```
External WS / Feeds ──> Rust sidecar (low-RSS async binary)
                          ├── High-frequency replaceable state ──> PostgreSQL (+ unencrypted Solid Cable)
                          ├── Config/watch changes             <── PostgreSQL LISTEN/NOTIFY (+ timer fallback)
                          ├── Singleton coordination           <-> PostgreSQL AdvisoryLease (shared with Ruby)
                          └── Rare complex domain events       ──> Internal Rails POST (signed HMAC + idempotent receipt)
```

### 1. Direct Solid Cable publishing (replaceable state only)
- Rust inserts directly into `solid_cable_messages` on the Cable database: `channel_hash` is the first 8 bytes of `SHA256(channel)` interpreted as a signed big-endian `i64` (including any `channel_prefix` from `config/cable.yml`).
- **Measured limit ([two-connection test](examples/rails8-sidecar/verify.rb)):** If an insert with ID **N** commits after ID **N+1** has already been observed by the Solid Cable listener, **N** is committed in PostgreSQL yet skipped by the subscriber (identical for Ruby and Rust writers). Always persist durable state first, treat broadcasts as refresh hints, and reload from the primary database on reconnect and periodically.
- Never use raw inserts when Solid Cable payload encryption is enabled, and schedule `SolidCable::TrimJob` independently of Rails write volume.

### 2. Signed Rust-to-Rails callback (durable domain transitions)
- Keep complex ActiveRecord callbacks and multi-table writes in Rails behind an internal `POST` endpoint authenticated with a **dedicated random secret** (at least 32 bytes; never hand `RAILS_MASTER_KEY` to a sidecar).
- Sign `(POST, query-free path, unix_timestamp, event_id, sha256_hex(raw_bytes))` with HMAC-SHA256 (`rails-bridge-hmac`), enforce a hard body-size cap at the reverse proxy plus a bounded read (`413`) in Rails before hashing, check a ±60 s window, and compare with `ActiveSupport::SecurityUtils.secure_compare`.
- Claim `event_id` + payload digest in the **same PostgreSQL transaction** as the domain write (`201` first apply, `200` identical retry, `409` conflicting payload, full rollback on `5xx` so retries are not orphaned). Use an outbox table on the Rust side when crash-loss before HTTP delivery is unacceptable.

### 3. Race-free `LISTEN`/`NOTIFY` wake-ups
- Execute `LISTEN <channel>` on a dedicated PostgreSQL session **before** loading the authoritative state snapshot (and repeat on every reconnect), keeping a fallback timer for coalesced or dropped notifications.

### 4. Rollout & runtime guardrails
- **Rollback entrypoint wrapper:** Keep the Ruby implementation in the same image behind a minimal POSIX `sh` `exec` switch gated by an env variable (e.g. `PUBLISHER=ruby`), setting `MALLOC_ARENA_MAX=2` to bound glibc arenas.
- **Dedicated PostgreSQL advisory lock session:** Share human-readable lock names via `pg_try_advisory_lock(hashtextextended($1::text, 0))` on a dedicated non-pooled session ([AdvisoryLease](crates/rails-solid-cable/src/lease.rs)), wrap Ruby lock calls in `connection.uncached` (avoiding `ActiveRecord::QueryCache`), halt processing once disconnect is observed (with TCP keepalives + SQL fencing checks for silent partitions).
- **Isolated multi-stage Docker builds:** Compile Rust with `cargo test --locked` in its own stage and decouple the Ruby `gems` stage from Rust source edits. Verify target arch (`linux/amd64` vs `arm64`), glibc, CA certs, and `LANG=C.UTF-8`.
- **Mandatory runtime checks:** Install a single explicit `rustls 0.23+` `CryptoProvider` at startup when using TLS/WSS, auto-retry only safe/idempotent `tokio-postgres` queries, clip UTF-8 with `floor_char_boundary` (`clip_utf8`), strip `\0` (`strip_pg_nul`) before writing to PostgreSQL `text`/`jsonb`, and open Ruby↔Rust pipes in binary mode (`binmode`).

## What this repository intentionally does not do

- **No whole-app Rails-to-Rust converter:** Rewriting CRUD, admin UI, Hotwire, or ActiveRecord models in Rust is out of scope.
- **No speculative ORM, reverse proxy, or template layer:** Additional boundaries (such as a Solid Queue Rust worker or a hot HTTP route) will only be added if backed by a concrete workload and live Rails contract tests.

Full operational checklist: [skills/rails2rust/SKILL.md](skills/rails2rust/SKILL.md).
