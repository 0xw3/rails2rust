# What we kept in Rails

The first extraction left the existing subscriber in place. Changing both ends at once would have made a missing update hard to diagnose. For the second process we also kept complex state changes in Rails. A small Ruby entry point gave us a way back on restart.

One early follow-up fix was to select a TLS provider explicitly at startup. If your process connects over WSS, build its actual TLS configuration in a startup test with the release features. The example here only talks to an isolated PostgreSQL instance over loopback. It does not exercise TLS.

The examples below use synthetic data. The late-commit experiment and the signed POST protocol were developed here. They are not accounts of production incidents.

## How the same bytes can go missing

Run `bin/verify --docker` from the repository root. [verify.rb](verify.rb) loads the schema shipped with the pinned gem. It subscribes through Action Cable and waits for the subscription callback before publishing.

First, [bin/publish](bin/publish) runs Rust, Ruby, then Rust again. Both paths get the same already-encoded bytes on standard input. The Ruby path decodes JSON, calls `ActionCable.server.broadcast` with the default coder and drains its background writer before exiting. The test compares raw channel, signed hash and payload in PostgreSQL and checks delivery after each switch. Set `PUBLISHER=ruby` before restarting to select Ruby.

Then the test forces a particular commit order, first entirely in Ruby and again with Rust publishing the second and third rows.

1. Save the first reading in the primary database. Open a Cable transaction and insert its notification with ID **N**. Keep that transaction open.
2. Save a second reading. Another connection commits notification **N+1**. Wait until the subscriber reports it. This callback is the synchronization point.
3. Commit **N**. Send **N+2** and wait for its callback.
4. Compare the readings, the three stored notifications and the two callbacks. Refresh from the primary database to recover the missing reading.

The [listener](https://github.com/rails/solid_cable/blob/v4.1.0/lib/action_cable/subscription_adapter/solid_cable.rb) has already advanced past **N**. The [next query](https://github.com/rails/solid_cable/blob/v4.1.0/app/models/solid_cable/message.rb) selects higher IDs. This test deliberately holds a transaction open to make that ordering deterministic. It says nothing about how often the gap occurs in an application. Revisit the test if the adapter changes.

For replaceable state, persist first and treat each broadcast as a reason to refresh. Also refresh on reconnect and periodically so a missing final update can heal. Keep the Cable write short. For work that must survive a crash, store an outbox entry in the same transaction as the business change and retry with a stable event ID. This example implements the receiver side only.

## Direct publishing checklist

```rust
// client points at the cable database. bytes already contain the Rails coder output.
rails_solid_cable::publish(&client, Some("lab"), "events", bytes).await?;
```

- Check [cable.yml](config/cable.yml) and the generated schema after every gem upgrade. The physical channel is `lab:events`. An absent prefix and an empty prefix produce different hashes. The example uses ASCII channel names and UTF-8 JSON payloads.
- The raw insert bypasses Rails model behavior. Never use it with encrypted payloads. The Rust process cannot infer encryption from the column types. Restrict its database permissions and keep credentials separate.
- Direct inserts do not trigger Solid Cable's automatic trim accounting. Schedule `SolidCable::TrimJob` often enough to keep up with writes and monitor old rows. The test ages one Rust row and runs the actual job.
- A successful SQL command gives a row count. It says nothing about connected clients. Never blindly retry an insert after a lost reply.

## Three other contracts

[Wakeups](../../crates/rails-solid-cable/src/wakeups.rs) validates the channel identifier and uses a dedicated session for `LISTEN <channel>`. Have Rails run `NOTIFY <channel>` in the transaction that updates state. [PostgreSQL registers the listener at commit](https://www.postgresql.org/docs/18/sql-listen.html). Wait for registration, read a fresh snapshot, then reload on either a matching wake-up or timeout. Repeat the sequence after a disconnect. This is independent of the Cable polling interval.

[AdvisoryLease](../../crates/rails-solid-cable/src/lease.rs) coordinates singleton cutovers between Ruby and Rust using `pg_try_advisory_lock(hashtextextended($1::text, 0))` on a dedicated, non-pooled PostgreSQL session. Because PostgreSQL computes the 64-bit hash on the server they share, Ruby and Rust pass the exact same string key without integer hash drift. On the Ruby side, always wrap `SELECT pg_try_advisory_lock(...)` and `SELECT pg_advisory_unlock(...)` in `connection.uncached` — when `ActiveRecord::QueryCache` is active (for example after an executor/Rack cycle), Rails caches the `SELECT` result and returns a stale `true` without querying PostgreSQL. The test verifies mutual exclusion in both directions, terminates the Rust lock backend with `pg_terminate_backend`, and checks that `lease.lost()` halts the Rust process once disconnect is observed before Ruby takes over. Note that silent network partitions only surface after TCP keepalive/timeout, so pair advisory locks with SQL fencing/generation checks for critical state writes.

[sign](../../crates/rails-bridge-hmac/src/lib.rs) and [Bridge.verify](bridge.rb) use a dedicated random key of at least 32 bytes and HMAC-SHA256. Join these five fields with a single LF between fields and no final LF.

```text
POST
/events
<Unix timestamp in seconds>
<event ID>
<lowercase hex SHA-256 of the exact request bytes>
```

The test body contains `雪` and a trailing newline. On the second attempt, Rack 3.2.9 had tagged the input string as ASCII-8BIT. Ruby's text-mode pipe tried to transcode it and raised `Encoding::UndefinedConversionError` before Rust could sign it. We now pass `binmode: true` to `Open3.capture3` and verify that removing just the newline invalidates the signature.

Send the lowercase hex signature as `X-Signature`, with `X-Timestamp` and `X-Event-ID`. No query string. [Bridge.verify](bridge.rb) checks `CONTENT_LENGTH` and reads at most 64 KiB + 1 byte (`413 Content Too Large`) before hashing or database work (in production, also enforce a hard body limit at the reverse proxy / web server before Rails buffers chunked requests), checks a 60-second window in both directions, and compares signatures with [ActiveSupport::SecurityUtils](https://api.rubyonrails.org/classes/ActiveSupport/SecurityUtils.html). Use authenticated transport in a deployed service.

The test deliberately leaves the counter missing. The first attempt returns 503 and the receipt rolls back. After the counter is created, the same signed request increments it once and returns 201. Repeating the same ID and bytes gets 200. Reusing the ID for different signed bytes gets 409. A timestamp alone cannot prevent replay inside the window. The unique index and the local writes must share a transaction. Keep receipts for the entire retry horizon. External effects require their own delivery and deduplication strategy.

## UTF-8, `LANG=C`, and PostgreSQL NUL bytes

The rollback test invokes [bin/publish](bin/publish) under `LANG=C LC_ALL=C` with multi-byte UTF-8 (`雪 & прилив`). Without `STDIN.binmode` and explicit `UTF-8` tagging in [publish.rb](publish.rb), a Ruby fallback running under a minimal cron/container locale defaults to `US-ASCII` and fails where Rust succeeds. The runtime stage in [Dockerfile](Dockerfile) also pins `LANG=C.UTF-8 LC_ALL=C.UTF-8`.

Both Ruby and Rust strings accept embedded `\0` (`\u0000`) as valid UTF-8, while PostgreSQL `text` and `jsonb` reject `0x00` and abort the transaction. [verify.rb](verify.rb) proves server-side PostgreSQL rejection of `\u0000` in `jsonb` (`PG::Error`) plus text-parameter rejection on `"привет\0雪мир"`, then passes the same input through [strip_pg_nul and clip_utf8](../../crates/rails-solid-cable/src/text.rs) with a 14-byte cap (landing inside the 3-byte `雪`) and persists the valid UTF-8 result (`"привет"`).
