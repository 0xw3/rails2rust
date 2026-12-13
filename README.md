# rails2rust

Keep Ruby on Rails for your product. Move only the heavy 24/7 I/O loops to Rust beside Rails 8 and PostgreSQL — with a Ruby rollback path and live contract tests.

## Why not rewrite all of Rails in Rust?

This repository is **not** a whole-app Rails-to-Rust converter, by design:

- **80% of a Rails app should stay in Rails.** CRUD screens, admin panels, forms, auth, migrations, ActiveRecord callbacks, and daily product changes are usually bounded by PostgreSQL and network latency, not Ruby CPU. Rewriting them in Rust slows down shipping for almost no operational gain.
- **Tune PostgreSQL and Rails first.** Missing indexes, N+1 queries, scattered chronological heap reads, PostgreSQL memory/JIT settings, Puma worker count, and Solid Queue polling intervals usually remove the bulk of web and job load in hours with zero dual-stack maintenance.
- **Extract only the narrow hot boundary.** Where Rust pays off immediately is **always-on 24/7 I/O daemons** (WebSocket streams, ingestors, long-lived connection holders) that consume disproportionate Ruby memory just to stay connected. Rust handles the high-frequency I/O and writes replaceable state to PostgreSQL; Rails keeps complex business transactions behind a signed callback.

We extracted two long-running WebSocket processes out of Ruby this way while keeping HTTP requests, jobs, and ActiveRecord in Rails. This repository packages the exact interop primitives, failure reproductions, and migration rules from that boundary.

## Run the experiment

From a checkout with Docker, a POSIX shell, and OpenSSL, run:

```sh
bin/verify --docker
```

This builds a single image containing both writers and starts a disposable PostgreSQL 18.7 container with separate application and Cable databases. Nothing connects to an existing database. The test containers are removed on exit.

With Ruby 3.4.13, Bundler 4.0.8, Rust 1.93.0 (including `rustfmt` and `clippy`), and Docker installed locally, run `bundle install` and `bin/verify`. The local run adds formatting and lint checks. `cargo test --locked` alone covers the Rust unit vectors only.

## Three committed rows, two callbacks

Hold the first Solid Cable insert open. Commit a second insert and wait for its callback. Commit the first insert, then send a third message to prove the subscriber is still working:

```text
REPRO ruby: stored ruby-late, ruby-early, barrier | received ruby-early, barrier
PASS primary snapshot recovered ruby-late
REPRO rust: stored rust-late, rust-early, barrier | received rust-early, barrier
PASS primary snapshot recovered rust-late
```

This is a synthetic regression test on Rails 8.1.4.1, Solid Cable 4.1.0, and PostgreSQL 18.7. The same gap appears with a Ruby writer. [Walk through the two transactions](examples/rails8-sidecar/README.md) or [read the test](examples/rails8-sidecar/verify.rb).

## Use the pieces separately

- [rails-solid-cable](crates/rails-solid-cable/src/lib.rs) inserts pre-encoded bytes into **unencrypted** Solid Cable. Use it for replaceable updates. The caller owns encoding, database access, and retention.
- [Wakeups](crates/rails-solid-cable/src/wakeups.rs) listens on a validated PostgreSQL notification channel for application state changes. Reload after connecting, on a matching notification, and on a fallback timer.
- [AdvisoryLease](crates/rails-solid-cable/src/lease.rs) holds a session-level PostgreSQL advisory lock (`hashtextextended($1::text, 0)`) shared with Ruby and resolves `lost()` once a lock-session disconnect is observed (pair with TCP keepalives and SQL fencing checks on silent network partitions).
- [UTF-8 & PG NUL helpers](crates/rails-solid-cable/src/text.rs) clip UTF-8 safely on character boundaries (`floor_char_boundary`) and strip `\0` bytes that are valid in Rust/Ruby strings but rejected by PostgreSQL `text`/`jsonb`.
- [rails-bridge-hmac](crates/rails-bridge-hmac/src/lib.rs) signs a query-free POST. The [Rails receiver](examples/rails8-sidecar/bridge.rb) caps body reads (`413`, alongside a reverse-proxy body limit in production), verifies the raw bytes, and deduplicates event IDs inside the domain transaction.

The crates are development versions in this Cargo workspace. The [example](examples/rails8-sidecar/) uses path dependencies. The executable is a one-shot test driver. The Rails test uses the subscription adapter directly and sends the signed request through Rack in process.

[Migration playbook](skills/rails2rust/SKILL.md) · [Architecture](ARCHITECTURE.md) · [Roadmap](ROADMAP.md) · [MIT license](LICENSE)
