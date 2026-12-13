# Roadmap

`rails2rust` stays deliberately narrow: every item shipped here must solve a concrete Rails 8 + PostgreSQL + Rust sidecar problem and carry an automated contract test against a real Rails runtime.

## Available and verified in the workspace
- [x] [Rails 8 sidecar contract lab](examples/rails8-sidecar/README.md) on disposable PostgreSQL 18.7 (`bin/verify` and `bin/verify --docker`), including the Solid Cable late-commit skip reproduction, primary-DB recovery, `TrimJob` retention check, and `Rust -> Ruby -> Rust` rollback under `LANG=C`.
- [x] [Signed POST crate](crates/rails-bridge-hmac/src/lib.rs) and [Rails receiver](examples/rails8-sidecar/bridge.rb) with `CONTENT_LENGTH`/bounded-read `413` protection, raw-byte verification, replay window, and transactional `event_id` deduplication (`201`/`200`/`409` + `503` rollback).
- [x] [Solid Cable & PostgreSQL interop crate](crates/rails-solid-cable/src/lib.rs): unencrypted Solid Cable 4.1.0 publisher, validated-channel [`Wakeups`](crates/rails-solid-cable/src/wakeups.rs), shared Ruby/Rust [`AdvisoryLease`](crates/rails-solid-cable/src/lease.rs) with `pg_terminate_backend` halt verification, and [`text.rs`](crates/rails-solid-cable/src/text.rs) UTF-8/NUL boundary guards.
- [x] [Agent migration playbook](skills/rails2rust/SKILL.md) covering Rule 0 (Rails + PostgreSQL tuning before Rust) through Rule 8 (UTF-8, `LANG=C`, and PostgreSQL `0x00` bytes).
- [x] [GitHub Actions CI](.github/workflows/ci.yml) running both `bin/verify` and `bin/verify --docker`.

## Next concrete steps
- [ ] **Reproducible steady-state RSS & CPU benchmark:** Measure a synthetic always-on WebSocket workload at equal connection counts (Ruby vs Rust) so memory and CPU numbers are published only when reproducible locally.
- [ ] **Optional Solid Queue worker contract test:** Only if backed by a live Rails 8 Solid Queue claim/heartbeat/retry/stalled-job verification test.
- [ ] **Tag `v0.1.0`:** Publish crates only after real-world usage confirms the small public APIs.

## Explicit non-goals
- Automatic whole-app conversion of Rails controllers, views, or ActiveRecord models to Rust.
- Reimplementing Rails auth, sessions, admin CRUD, or HTML rendering in Rust without a proven bottleneck that cannot be solved in SQL/PostgreSQL/Puma first.
