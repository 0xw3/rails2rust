require_relative "boot"
require_relative "bridge"
require "open3"
require "timeout"

def check(condition, message)
  raise message unless condition
end

def run!(*command, body: "")
  output, error, result = Open3.capture3(*command, stdin_data: body, binmode: true)
  raise "child failed: #{error}" unless result.success?
  output.strip
end

def read_event(queue)
  raw = queue.pop(timeout: 5)
  check(raw, "subscriber timed out")
  JSON.parse(raw)["step"]
end

def publish(step, impl: "rust", env: {})
  run!(env.merge("PUBLISHER" => impl), File.join(__dir__, "bin/publish"),
       body: ActiveSupport::JSON.encode(step: step, label: "雪 & прилив"))
end

def prepare
  primary = ActiveRecord::Base.connection
  cable = SolidCable::Record.connection
  check(primary.current_database == "lab_primary" && cable.current_database == "lab_cable",
        "only run with bin/verify")
  check(cable.tables.empty? && primary.tables.empty?, "expected empty databases")

  # Use the pinned gem's generator, on the cable connection only.
  schema = File.join(Gem.loaded_specs.fetch("solid_cable").full_gem_path,
                     "lib/generators/solid_cable/install/templates/db/cable_schema.rb")
  ActiveRecord::Base.connected_to(role: :writing) do
    ActiveRecord::Base.establish_connection(:cable)
    ActiveRecord::Schema.verbose = false
    load schema
  ensure
    ActiveRecord::Base.establish_connection(:primary)
  end
  check(!ActiveRecord::Base.connection.table_exists?(:solid_cable_messages), "leaked into primary")
  ActiveRecord::Base.connection.create_table(:readings) do |t|
    t.string :source, null: false
    t.string :name, null: false, index: { unique: true }
  end
  ActiveRecord::Base.connection.create_table(:counters) do |t|
    t.integer :value, null: false, default: 0
  end
  ActiveRecord::Base.connection.create_table(:receipts) do |t|
    t.string :event_id, null: false, index: { unique: true }
    t.string :digest, null: false
  end
end

class Reading < ActiveRecord::Base
end

def verify_late_commit(events, impl)
  model = SolidCable::Message
  start = model.maximum(:id)
  # Two independent changes are durable before their broadcast attempts.
  Reading.create!(source: impl, name: "#{impl}-late")
  received = []
  model.transaction do
    model.broadcast("lab:events", JSON.generate(step: "#{impl}-late"))
    Reading.create!(source: impl, name: "#{impl}-early")
    publish("#{impl}-early", impl: impl)
    received << read_event(events)
    check(received.last == "#{impl}-early", "higher ID must arrive before lower ID commits")
  end
  publish("barrier", impl: impl)
  check(read_event(events) == "barrier", "listener behavior changed, revisit the late-commit note")
  stored = model.where("id > ?", start).order(:id).map { |m| JSON.parse(m.payload)["step"] }
  check(stored == ["#{impl}-late", "#{impl}-early", "barrier"], "missing committed rows")
  puts "REPRO #{impl}: stored #{stored.join(', ')} | received #{received.first}, barrier"

  # Reload the whole source without knowing the name of the missed reading.
  current = Reading.where(source: impl).pluck(:name)
  check(current - received == ["#{impl}-late"], "expected exactly the late write on refresh")
  puts "PASS primary snapshot recovered #{(current - received).first}"
end

def verify_cable
  model = SolidCable::Message
  { "events" => -8780867286240890357, "lab:events" => -6733339167031177445,
    "lab:雪" => 7144768397439014841, ":events" => -4166758192322007110 }.each do |name, value|
    check(model.channel_hash_for(name) == value, "hash drift for #{name}")
  end
  adapter = ActionCable.server.pubsub
  events = Queue.new
  ready = Queue.new
  callback = ->(bytes) { events << bytes }
  adapter.subscribe("events", callback, -> { ready << true })
  check(ready.pop(timeout: 5), "subscription failed")
  %w[rust ruby rust].each do |impl|
    publish("same", impl: impl, env: { "LANG" => "C", "LC_ALL" => "C" })
    check(read_event(events) == "same", "rollback failed for #{impl}")
  end
  rows = model.order(:id).to_a
  check(rows.size == 3 && rows.map { |r| [r.channel, r.channel_hash, r.payload] }.uniq.one?,
        "Ruby and Rust stored different bytes")
  check(rows.first.channel == "lab:events" && rows.all? { |r| (Time.current - r.created_at).abs < 30 },
        "bad prefix or UTC timestamp")
  puts "PASS Rust -> Ruby -> Rust: same channel, signed hash and payload on separate cable DB"

  %w[ruby rust].each { |impl| verify_late_commit(events, impl) }

  before = model.count
  model.where(id: rows.first.id).update_all(created_at: 2.days.ago)
  SolidCable::TrimJob.perform_now
  check(!model.exists?(rows.first.id) && model.count == before - 1, "retention mismatch")
  puts "PASS Rails TrimJob removed only the aged Rust row"
ensure
  adapter&.unsubscribe("events", callback)
  adapter&.shutdown
end

def verify_bridge
  Rails.application.routes.draw { post "/events", to: "events#create" }
  rack = Rack::MockRequest.new(Rails.application)
  time = Time.now.to_i
  body = "{\"text\":\"雪\"}\n"
  signed = lambda do |data, at|
    signature = run!(ENV.fetch("SIDECAR"), "sign", "demo-1", at.to_s, body: data)
    { "HTTP_X_TIMESTAMP" => at.to_s, "HTTP_X_EVENT_ID" => "demo-1",
      "HTTP_X_SIGNATURE" => signature, input: data, "CONTENT_TYPE" => "application/octet-stream" }
  end
  headers = signed.call(body, time)
  # Force a domain failure after the receipt insert. The same ID must remain usable.
  check(rack.post("/events", headers).status == 503 && Receipt.count.zero?, "orphan receipt")
  Counter.create!(id: 1)
  oversized = "x" * (Bridge::MAX_BODY_BYTES + 1)
  [
    [signed.call(oversized, time), 413],
    [headers.merge(input: body.chomp), 401],
    [headers.merge("HTTP_X_EVENT_ID" => "other"), 401],
    [signed.call(body, time - 120), 401],
    [signed.call(body, time + 120), 401],
    [headers, 201], [headers, 200], [signed.call("changed", time), 409]
  ].each do |request, expected|
    response = rack.post("/events", request)
    check(response.status == expected, "expected #{expected}, got #{response.status}")
  end
  check(rack.post("/events?extra=1", headers).status == 401, "query accepted")
  check(Receipt.count == 1 && Counter.find(1).value == 1, "duplicate effect or lost retry")
  puts "PASS Rails POST: size cap, tampering and clock skew rejected, failure rolled back, retry applied once, conflict rejected"
end

def verify_lease
  conn = ActiveRecord::Base.connection
  key = "lab:holder:0"
  sidecar = ENV.fetch("SIDECAR")
  # Mandatory in Rails: ActiveRecord::QueryCache caches `SELECT pg_try_advisory_lock(...)`
  # across a request/executor scope and can return a stale `true` without hitting PostgreSQL!
  try_lock = lambda do
    conn.uncached do
      conn.exec_query("SELECT pg_try_advisory_lock(hashtextextended($1::text, 0)) AS v", "lease", [key]).first.fetch("v")
    end
  end
  unlock = lambda do
    conn.uncached do
      conn.exec_query("SELECT pg_advisory_unlock(hashtextextended($1::text, 0)) AS v", "lease", [key]).first.fetch("v")
    end
  end

  check(try_lock.call == true, "Ruby failed to acquire initial advisory lock")
  begin
    check(run!(sidecar, "lease", "try", key) == "CONTENDED",
          "Rust must not acquire advisory lock while Ruby holds it")
  ensure
    check(unlock.call == true, "Ruby failed to unlock initial advisory lock")
  end

  Open3.popen3(sidecar, "lease", "hold-until-lost", key) do |stdin, stdout, stderr, wait_thr|
    stdin.close
    line = stdout.gets&.strip
    raise "Rust failed to acquire advisory lock: #{stderr.read}" unless line&.start_with?("LOCKED ")
    rust_pid = Integer(line.split.last)
    ruby_attempt = try_lock.call
    check(ruby_attempt == false, "Ruby acquired advisory lock while Rust held it (got #{ruby_attempt.inspect})")
    conn.uncached { conn.exec_query("SELECT pg_terminate_backend($1::integer)", "terminate", [rust_pid]) }
    lost_line = stdout.gets&.strip
    unless lost_line == "LOST" && wait_thr.value.success?
      raise "Rust holder did not halt immediately on lock session loss (#{lost_line.inspect}): #{stderr.read}"
    end
  end

  check(try_lock.call == true, "lock was not released after backend termination")
  check(unlock.call == true, "final unlock failed")
  puts "PASS Advisory lock: Ruby <-> Rust mutual exclusion and halt on backend termination"
end

def verify_utf8_and_pg_nul
  conn = ActiveRecord::Base.connection
  # Prove server-side PostgreSQL rejection of Unicode NUL (\u0000) in jsonb.
  server_rejected = false
  begin
    conn.uncached { conn.exec_query("SELECT '{\"v\":\"a\\u0000b\"}'::jsonb") }
  rescue ActiveRecord::StatementInvalid => e
    server_rejected = e.cause.is_a?(PG::Error)
  end
  check(server_rejected, "PostgreSQL server unexpectedly accepted \\u0000 in jsonb")

  # Both Ruby and Rust consider "\0" valid UTF-8, yet libpq/PostgreSQL rejects 0x00 in text.
  raw = "привет\0雪мир"
  check(raw.valid_encoding?, "expected valid UTF-8 with embedded NUL")
  text_rejected = false
  begin
    Reading.create!(source: "utf8", name: raw)
  rescue ActiveRecord::StatementInvalid, ArgumentError
    text_rejected = true
  end
  check(text_rejected, "text insert unexpectedly accepted a NUL byte")

  # Sanitize NULs and clip inside a multi-byte UTF-8 boundary (14 bytes cuts mid-char on '雪').
  clean = run!(ENV.fetch("SIDECAR"), "sanitize", "14", body: raw).force_encoding(Encoding::UTF_8)
  check(clean.valid_encoding? && clean.bytesize <= 14 && clean == "привет",
        "unexpected sanitized UTF-8 output: #{clean.inspect}")
  Reading.create!(source: "utf8", name: clean)
  puts "PASS UTF-8 & PG NUL: LANG=C rollback, PG server rejected \\u0000 in jsonb, Rust clip+strip persisted cleanly"
end

$stdout.sync = true
Timeout.timeout(60) do
  prepare
  puts "Rails #{Rails.version}, solid_cable #{SolidCable::VERSION}, PostgreSQL #{ActiveRecord::Base.connection.select_value('SHOW server_version')}"
  verify_cable
  verify_bridge
  run!(ENV.fetch("SIDECAR"), "wakeups")
  puts "PASS LISTEN: initial state, notification, timer, reload after disconnect"
  verify_lease
  verify_utf8_and_pg_nul
end
