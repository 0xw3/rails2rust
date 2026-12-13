---
name: rails2rust
description: Incremental Ruby on Rails (especially Rails 8 + PostgreSQL + Solid Queue / Solid Cable) to Rust migration rules, decision tree, interop patterns, and production rollout guardrails.
---

# `rails2rust` Migration Playbook

Use this playbook before extracting any part of a Ruby on Rails application into Rust. The rules below focus on maximizing memory and latency wins while preventing silent behavioral drift, duplicate writes, and deploy regressions.

---

## Rule 0 — Profile Rails + PostgreSQL First (Do Not Reach for Rust Prematurely)

Before writing a single line of Rust, prove the bottleneck is Ruby itself rather than PostgreSQL or Rails configuration.

Check these first — in many Rails applications they resolve the bulk of web and job bottlenecks without dual-language maintenance:

1. **PostgreSQL telemetry (`pg_stat_statements`, slow query log, `pg_stat_user_tables`):**
   - Inspect high `seq_tup_read` **together with table size and `EXPLAIN (ANALYZE, BUFFERS)`** (small lookup tables can have high `seq_tup_read` without benefiting from an index; large tables often need a targeted composite/partial index or N+1 removal).
   - Watch for **scattered chronological heap reads**: when rows for hundreds of entities are inserted chronologically, fetching one entity's history can touch thousands of scattered 8 KB heap pages (tens of megabytes of random SSD I/O). Rewriting the handler in Rust will not fix disk I/O — fix it first with pre-aggregated rollup tiers, covering indexes (`INCLUDE (...)` for Index-Only Scans), or counter caches.
   - Run production index migrations safely under statement timeouts: use `disable_ddl_transaction!`, `algorithm: :concurrently`, and `if_not_exists: true`, and review `db/schema.rb` diffs for unrelated PostgreSQL version noise.
   - Check cache hit ratio (`pg_stat_database`) and memory settings (`shared_buffers`, `effective_cache_size`, `work_mem`).
   - Benchmark `SET LOCAL jit = off` inside an explicit `BEGIN; ... COMMIT;` block with `EXPLAIN (ANALYZE, BUFFERS)` on slow OLTP/window/rollup queries — PostgreSQL JIT compilation can add noticeable overhead to short analytical queries.
2. **Puma & Rails web tier:**
   - Verify YJIT is enabled on web/job processes.
   - Check whether single-mode Puma is GVL-saturated between user requests and webhook/worker POSTs; evaluate cluster mode (`WEB_CONCURRENCY >= 2` with `preload_app!`) while accounting for higher total RSS and increased PostgreSQL connection pool demand before introducing an Axum reverse proxy. Move any in-process `/ready` warmup flag to a shared store (e.g. a file in `/tmp` or `Rails.cache`) so every forked worker answers health checks consistently.
3. **Solid Queue (`config/queue.yml`) & Rails 8 SQLite defaults:**
   - Separate latency-critical queues (short `polling_interval`) from background queues (longer `polling_interval`) before blaming Ruby CPU. On default Rails 8 SQLite apps, `polling_interval: 0.1` across worker pools hammers SQLite 10–20 times/sec even with empty queues.
   - Audit recurring jobs for redundant enqueuing or missing cooldowns/dedup.
   - If the app runs on SQLite with no 24/7 I/O daemons (just CRUD, Turbo Streams, and occasional PDF/email jobs), **stop here and stay in Rails** — fix N+1s, SQL aggregations, caching, and queue polling rather than introducing Rust.

**Proceed to Rust when profiling proves:**
- An always-on 24/7 I/O daemon (WebSocket/stream/poller) consumes disproportionate RAM and steady CPU just to hold connections;
- A hot HTTP/WS boundary saturates Puma threads under burst traffic even after SQL/index fixes;
- A memory-heavy batch/rollup worker causes OOM pressure in Ruby; or
- A pure CPU/allocation loop dominates wall time after SQL is already fast.

---

## Rule 1 — Pick the Right Boundary (Order by ROI & Safety)

Prefer the smallest, cleanest boundary that solves the measured bottleneck:

| Priority | Boundary | Target Effect (Measure Before/After) | Complexity / Risk |
| --- | --- | --- | --- |
| 1 *(verified here)* | **Standalone 24/7 I/O daemon / sidecar** (WS, feeds, streams) | Compare RSS and CPU at equal connection counts | Low — isolated process, clean rollback |
| 2 *(optional)* | **Dedicated Rust queue worker** (Solid Queue / Sidekiq) | Lower peak worker RSS, isolated from HTTP serving | Medium — must match job payload, leases, and retry semantics |
| 3 *(optional)* | **Hybrid reverse proxy** (Axum in front of Puma) | Offloads bursty hot reads/ingests | Medium-High — requires session/CSRF/key-rotation parity |
| 4 *(optional)* | **In-process native extension** (`magnus` / `rb-sys`) | Reduces Ruby GC churn on pure compute | Medium — must release GVL safely (no Ruby API calls without GVL) & beat FFI overhead |

Never rewrite CRUD screens, admin panels, or rapidly changing product controllers in Rust. Keep Rails where product iteration speed matters.

---

## Rule 2 — Use "Rust-Shell + Rails-Domain Callback" for Complex ActiveRecord Logic

Do **not** re-implement complex ActiveRecord callbacks, validations, state machines, or multi-table domain transactions in Rust just to migrate a 24/7 daemon.

Split responsibilities at the frequency boundary:
- **Rust owns the hot path:** long-lived WebSockets/HTTP connections, reconnects, **persistent multiplexed WS pipes** (prefer native `SUBSCRIBE`/`UNSUBSCRIBE` frames over opening a fresh TLS+WS handshake per entity, avoiding repeated DNS/TCP/TLS handshakes and connection-cap churn), **upstream throttling/conflation** (coalesce bursty high-frequency ticks before writing to PostgreSQL or Solid Cable), heartbeats, advisory leases, and simple idempotent writes.
- **Rails owns complex domain transitions:** rare events that must fire ActiveRecord callbacks, audit journals, notifications, or multi-table invariants. Rust forwards those events to an internal Rails endpoint.

### Internal Bridge Security & Delivery Guardrails

The [signed POST test](../../examples/rails8-sidecar/verify.rb) and [Rails receiver](../../examples/rails8-sidecar/bridge.rb) exercise body size limits (`413`), changed bytes, non-ASCII binary request bodies (Rack `ASCII-8BIT` handling), clock skew, redelivery, and conflicting reuse of an event ID. The receiver increments a counter and records the event ID in one transaction; when the domain write fails (`503`), the receipt claim rolls back so the same event ID can be retried cleanly.

1. **Dedicated bridge secret (do not hand `RAILS_MASTER_KEY` to a daemon):** Provision a dedicated random secret of at least 32 bytes (e.g. `BRIDGE_HMAC_SECRET`) rather than exposing the app's master decryption key to every sidecar.
2. **Sign every request and cap body size before hashing:** Sign the canonical request (`POST\n<query-free path>\n<unix_timestamp>\n<event_id>\n<sha256_hex(raw_bytes)>` in [`rails-bridge-hmac`](../../crates/rails-bridge-hmac/src/lib.rs)) with HMAC-SHA256. Enforce a hard body-size cap at the reverse proxy / web server before Rails buffers a chunked request, and also enforce an in-app cap via `CONTENT_LENGTH` + bounded `request.body.read(max_bytes + 1)` (`413 Content Too Large`) *before* computing SHA-256 or touching the database. Verify with `ActiveSupport::SecurityUtils.secure_compare`, reject non-empty query strings, enforce a short replay window (e.g. ±60 s), and always treat request bodies as raw bytes (`binmode` / `ASCII-8BIT`) so UTF-8 characters or trailing newlines are never transcoded between retries.
3. **Prevent event loss and duplicate effects:** Claim `event_id` (with a payload digest) in the **same database transaction** as the domain write (`201` first apply, `200` identical retry, `409` conflicting payload under the same ID). If losing an event on a Rust crash before the HTTP POST is unacceptable, persist an outbox row on the Rust side first and retry with the stable `event_id`.

---

## Rule 3 — Publish Directly to Rails 8 Solid Cable from Rust (With Full Contract Checks)

When a Rust daemon produces real-time updates consumed by ActionCable / Turbo Streams in Rails 8 (`solid_cable` on PostgreSQL), Rust can insert directly into `solid_cable_messages` — avoiding Redis and Puma round-trips.

In Rails 8 `solid_cable`, `channel_hash` is computed as the **first 8 bytes of `SHA256(channel)` interpreted as a signed big-endian 64-bit integer (`i64`)**:

```rust
use sha2::{Digest, Sha256};

pub fn solid_cable_channel_hash(channel: &str) -> i64 {
    let digest = Sha256::digest(channel.as_bytes());
    i64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3],
        digest[4], digest[5], digest[6], digest[7],
    ])
}
```

Run `bin/verify --docker` from the repository root. In the [late-commit experiment](../../examples/rails8-sidecar/README.md), Rails can skip a committed row even with a correct hash. Refresh replaceable state from a durable source on reconnect and periodically. Keep must-deliver events in a separate outbox.

**Mandatory Solid Cable compatibility checks (do not ship with only the hash function):**
- Reject direct plaintext writes when payload encryption is enabled. The column types alone cannot identify an encrypted configuration.
- Schedule and monitor trimming separately. Direct inserts bypass automatic trim accounting.
- Pin and verify against your installed `solid_cable` gem version (`SolidCable::Message` schema and hashing may change across major versions).
- Match the exact channel string including any `channel_prefix` from `config/cable.yml`.
- Connect to the dedicated Cable database (`cable` database config) if your Rails app uses multi-DB.
- Match column types and payload encoding (`channel` / `payload` binary/JSON format and `created_at` timestamp) and ensure `solid_cable`'s trimming/retention still cleans up Rust-inserted rows.
- Write an **end-to-end integration test** confirming a real Rails ActionCable subscriber receives and decodes a row inserted by Rust.

---

## Rule 4 — Use PostgreSQL `LISTEN`/`NOTIFY` Correctly (Race-Free Ordering)

When Rails writes subscription or work rows to PostgreSQL that a Rust daemon watches (see [`Wakeups::listen`](../../crates/rails-solid-cable/src/wakeups.rs)), `LISTEN`/`NOTIFY` removes the fixed delay of pure polling loops — **only if wired in the right order**:

1. Validate the channel identifier and execute `LISTEN <channel_name>` on a dedicated PostgreSQL connection **first**.
2. **After** `LISTEN` is acknowledged, load the full current state from PostgreSQL (this closes the race window for writes that happened while connecting).
3. Repeat steps 1–2 on **every** reconnect, and filter incoming notifications by `msg.channel() == expected_channel`.
4. Keep a coarse timer (e.g. 2–5 s) as a fallback safety net: PostgreSQL coalesces identical notifications within a transaction and drops notifications across disconnects.
5. Do not assume sub-millisecond delivery guarantees — treat `NOTIFY` as a fast wake-up hint and measure actual wake-to-action latency under load.

---

## Rule 5 — Keep a Safe Rollback Wrapper & Dedicated Advisory Lock Session

Keep the existing Ruby daemon intact during initial rollout so rollback does not require a Docker rebuild or topology rewrite.

### Entrypoint wrapper (`bin/<daemon>`)
- A minimal POSIX shell wrapper (`#!/bin/sh`, as in [`examples/rails8-sidecar/bin/publish`](../../examples/rails8-sidecar/bin/publish)) avoids starting the Ruby VM at all when dispatching to Rust:
  ```sh
  #!/bin/sh
  set -eu
  if [ "${RAILS_ENV:-}" = "production" ] && \
     [ "${NO_RUST:-0}" != "1" ] && \
     [ "${MY_DAEMON_IMPL:-rust}" != "ruby" ] && \
     [ -x /usr/local/bin/my-daemon-rs ]; then
    export MALLOC_ARENA_MAX="${MALLOC_ARENA_MAX:-2}"
    exec /usr/local/bin/my-daemon-rs "$@"
  fi
  exec bundle exec ruby "$(dirname "$0")/my-daemon.rb" "$@"
  ```
- If you embed the `exec` check at the top of an existing Ruby `bin/<daemon>` before `require_relative "../config/environment"`, it still skips booting Rails/Bundler, though the Ruby binary itself launches briefly before `exec`.
- Note: switching back to Ruby requires restarting the container/process (plan rolling restarts accordingly), and `MALLOC_ARENA_MAX=2` bounds glibc arena count rather than eliminating allocator fragmentation completely.

### Shared PostgreSQL advisory lock guardrails
Sharing the same advisory lock key between Ruby and Rust prevents overlap during rolling deploys and rollbacks only when the session lifecycle is enforced (see [`AdvisoryLease`](../../crates/rails-solid-cable/src/lease.rs) and `verify_lease` in [`verify.rb`](../../examples/rails8-sidecar/verify.rb)):
- Hash human-readable lock names on the shared PostgreSQL server via `pg_try_advisory_lock(hashtextextended($1::text, 0))` on a **dedicated, pinned PostgreSQL connection** to the exact same database (never through a transaction-pooled pgbouncer endpoint) so Ruby and Rust never drift on integer hash encoding.
- **Bypass Rails `ActiveRecord::QueryCache` on the Ruby side:** always wrap `SELECT pg_try_advisory_lock(...)` / `SELECT pg_advisory_unlock(...)` in `connection.uncached { ... }` (or use `execute`), otherwise an active query cache returns a cached `true` from an earlier lock check without touching PostgreSQL.
- Poll the underlying lock connection inside your main `tokio::select!` loop (`lease.lost()`) and **stop processing as soon as disconnect is observed**; configure TCP keepalives (since silent network blackholes delay socket disconnect detection) and re-acquire the lock on a fresh session before resuming work.
- For critical state mutations where stale writers could race during a network partition, pair the advisory lock with a monotonic **fencing token / lease generation** checked in SQL.

---

## Rule 6 — Docker Multi-Stage Builds & Mandatory Rust Runtime Guardrails

### Build inside the existing Rails `Dockerfile`
Add a dedicated, cached build stage per Rust binary so Ruby-only deploys never recompile Rust and the Rust toolchain never enters the runtime image:

```dockerfile
FROM docker.io/library/rust:1.93-bookworm AS rust-daemon-build
WORKDIR /src/my-daemon-rs
COPY rust/my-daemon-rs/Cargo.toml rust/my-daemon-rs/Cargo.lock ./
COPY rust/my-daemon-rs/src ./src
# Also COPY build.rs, tests/, fixtures/, or workspace crates when present
# so `cargo test --locked` executes the full suite.
RUN cargo test --locked && \
    cargo build --locked --release --bin my-daemon-rs && \
    install -m 0755 target/release/my-daemon-rs /usr/local/bin/my-daemon-rs
```

**Runtime image & build hygiene checks:**
- **Decouple the Ruby gem stage from the Rust source build stage** (`FROM rust:...-bookworm AS gems`, not `FROM build AS gems`, as in [`examples/rails8-sidecar/Dockerfile`](../../examples/rails8-sidecar/Dockerfile)): editing Rust code must never invalidate `bundle install`.
- Match OS/glibc versions and target architecture (`linux/amd64` vs `arm64` when building on Apple Silicon) between the Rust builder stage and the Rails runtime stage, or link statically (`musl`).
- Verify runtime shared libraries (`libssl`, `libpq` if dynamically linked), `LANG=C.UTF-8 LC_ALL=C.UTF-8`, and up-to-date CA certificates (`ca-certificates`) exist in the final image.
- Exclude `/target/` and compiled `.so`/`.bundle` artifacts from `.dockerignore` and any packaging/module-list checks so build outputs never leak into Ruby or worker bundles.

### Runtime Pitfalls That Pass Unit Tests and Fail in Production
1. **`rustls 0.23+` `CryptoProvider` initialization:**
   Enable a single explicit provider feature in `Cargo.toml` (`ring` or `aws-lc-rs`) and install it explicitly at startup when using `reqwest`, `tokio-tungstenite`, or `rustls`:
   ```rust
   rustls::crypto::ring::default_provider()
       .install_default()
       .expect("rustls CryptoProvider should install once at startup");
   ```
   Without an explicit default provider, when transitive dependencies activate both `ring` and `aws-lc-rs`, the crate can compile and pass offline unit tests yet panic at runtime as soon as a TLS client config is constructed (even before the handshake).
2. **`tokio-postgres` reconnects — retry ONLY safe/idempotent operations:**
   In a hybrid deployment, PostgreSQL restarts during upgrades or config tuning. Auto-reconnecting a closed `tokio_postgres::Client` is good, **but blindly retrying an arbitrary write after a mid-flight disconnect can duplicate a transaction the server already committed**.
   - Auto-retry read queries and strictly idempotent statements (`INSERT ... ON CONFLICT DO NOTHING/DO UPDATE`).
   - For non-idempotent writes, use an explicit idempotency key or inspect persisted state before retrying.
3. **Graceful `SIGINT`/`SIGTERM` shutdown:**
   Trap `SIGTERM` (Docker/Kamal/systemd stop), drain or checkpoint in-flight work, close external WebSockets, and release PostgreSQL advisory locks cleanly so external connection limits are not exhausted during rolling deploys.

---

## Rule 7 — Verify Every Contract Against Live Ruby Output & Isolate Side Effects

Never guess Ruby/Rails behavior from memory:
- **Test vectors from Ruby:** Lock `solid_cable_channel_hash`, `Zlib.crc32` sharding/bucketing, HMAC request signing, cookie encryption/decryption (matching the app's exact serializer, digest, cipher, and key rotation settings), and timestamp formatting with unit tests generated directly from the target Ruby/Rails runtime.
- **Separate `--once` from `--dry-run`:** `--once` runs a single real turn and may mutate the database or call external APIs; provide an explicit `--dry-run` / side-effect isolation flag when testing against non-throwaway environments.
- **Isolate shadow runs:** Never run a shadow Rust instance against live DB writes, outbound webhooks, or user notifications without stubbing/suppressing side effects.
- **Inject clocks for signing and replay windows:** Pass explicit timestamps or a clock into signers and verifiers rather than calling `SystemTime::now()` / `Time.now` deep inside signing logic, so deterministic tests never flake on wall-clock drift.
- **Test failure modes:** Verify DB restart recovery, advisory-lock loss, malformed upstream frames, and rollback to Ruby before declaring cutover complete.

---

## Rule 8 — Guard UTF-8, `LANG=C` Locales, Byte Limits, and PostgreSQL NUL Bytes

Encoding mismatches are one of the highest-frequency sources of repeat regressions when Ruby, shell scripts, Rust, and PostgreSQL share a pipeline (covered by [`text.rs`](../../crates/rails-solid-cable/src/text.rs) and `verify_utf8_and_pg_nul` in [`verify.rb`](../../examples/rails8-sidecar/verify.rb)):

1. **Never truncate UTF-8 by raw bytes:**
   - Shell `cut -c` counts characters on macOS UTF-8 locales (tests pass locally) and cuts **by bytes** on Linux `LANG=C` (splitting 2-byte Cyrillic or 3-byte CJK characters into invalid UTF-8). Always test truncation under `LANG=C LC_ALL=C` on shifted multi-byte inputs.
   - Ruby `str.byteslice(0, n)` can leave invalid UTF-8 at the boundary; Rust `&s[..n]` **panics at runtime** (`byte index is not a char boundary`). Use `s.floor_char_boundary(max_bytes)` (`clip_utf8` in `rails-solid-cable`).
2. **Strip or reject `\0` (`0x00`) before PostgreSQL `text`/`jsonb` writes:**
   - Both Rust `String` and Ruby `String` treat `\0` (`\u0000` from JSON) as valid UTF-8, but PostgreSQL `text` and `jsonb` reject `0x00` and roll back the entire transaction. Sanitize strings at the ingress boundary (`strip_pg_nul`).
3. **Never rely on host locale for Ruby fallbacks, pipes, or SSH/cron tools:**
   - Rust always operates on UTF-8 regardless of `LANG`, while Ruby in non-interactive shells, cron, systemd, or minimal Docker containers defaults `Encoding.default_external` to `US-ASCII` and crashes with `ArgumentError: invalid byte sequence in US-ASCII` / `Encoding::UndefinedConversionError`.
   - Set `LANG=C.UTF-8 LC_ALL=C.UTF-8` in Docker runtime stages and service units, open Ruby↔Rust stdio pipes in binary mode (`binmode: true` / `STDIN.binmode`), and validate `force_encoding(Encoding::UTF_8)` explicitly.
4. **Handle broken bytes in HTTP paths and non-ASCII URLs defensively:**
   - Inspect untrusted HTTP request paths as raw bytes (`.b`) and return `400` on invalid UTF-8 bytes (`/%FF`) instead of concatenating UTF-8 strings in middleware and raising `500`.
   - Percent-encode non-ASCII characters (such as CJK symbols) in outbound HTTP paths and query parameters.

---

## Pre-Cutover Checklist

- [ ] Rule 0 checked: SQL plans (`EXPLAIN (ANALYZE, BUFFERS)`), scattered heap reads, `CONCURRENTLY` indexes, N+1s, PG tuning, and Puma shared `/ready` / queue settings verified first.
- [ ] Boundary chosen cleanly; complex AR callbacks stay in Rails via a signed, replay-protected bridge (with transactional outbox + dedup where loss is unacceptable).
- [ ] All shared hashes, signatures, cookies, and formats tested against real Ruby/Rails vectors (`cargo test --locked`), plus an end-to-end Rails subscriber test if publishing to Solid Cable.
- [ ] `LISTEN` runs before state reload (and on every reconnect), with a fallback timer.
- [ ] Explicit `rustls` `CryptoProvider` feature + startup install checked (no silent `let _ =`).
- [ ] `tokio-postgres` retries restricted to safe/idempotent queries; dedicated advisory-lock session (`connection.uncached` on Ruby side) halts on drop; `SIGTERM` cleanup tested.
- [ ] Rollback entrypoint wrapper kept with env toggle, `MALLOC_ARENA_MAX=2`, decoupled `gems` Docker stage, `LANG=C.UTF-8`, and matching builder/runtime arch + glibc + CA certs.
- [ ] UTF-8 byte clipping (`floor_char_boundary`), PostgreSQL `\0` NUL-byte sanitization, binary pipes (`binmode`), and `LANG=C` rollback tested.
- [ ] `--dry-run` / isolated parity check, failure-mode tests, and live before/after metrics captured.
