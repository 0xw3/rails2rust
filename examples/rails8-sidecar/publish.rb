require_relative "boot"

# Read stdin as raw bytes and tag UTF-8 explicitly so non-interactive LANG=C shells
# never fail JSON parsing with US-ASCII encoding errors during a Ruby rollback.
STDIN.binmode
payload = STDIN.read.force_encoding(Encoding::UTF_8)
raise "invalid UTF-8 on stdin" unless payload.valid_encoding?

# Exercise the default Rails JSON coder, then drain the asynchronous writer.
ActionCable.server.broadcast("events", JSON.parse(payload))
ActionCable.server.pubsub.shutdown
