require "openssl"

module Bridge
  MAX_BODY_BYTES = 65_536

  # Verifies method, empty query string, bounded body size, replay window and HMAC-SHA256.
  # Note: also enforce a hard body-size cap at the reverse proxy / web server before Rails.
  # Returns [:ok, event_id, body_sha256_hex], [:content_too_large], or [:unauthorized].
  def self.verify(request, key:, max_bytes: MAX_BODY_BYTES, now: Time.now.to_i)
    return [:unauthorized] unless key.bytesize >= 32 && request.post? && request.query_string.empty?

    declared_len = request.get_header("CONTENT_LENGTH")
    if declared_len && /\A[0-9]+\z/.match?(declared_len) && declared_len.to_i > max_bytes
      return [:content_too_large]
    end

    timestamp = request.get_header("HTTP_X_TIMESTAMP").to_s
    id = request.get_header("HTTP_X_EVENT_ID").to_s
    signature = request.get_header("HTTP_X_SIGNATURE").to_s
    return [:unauthorized] unless /\A[0-9]{1,20}\z/.match?(timestamp) && (now - timestamp.to_i).abs <= 60
    return [:unauthorized] unless /\A[a-zA-Z0-9_-]{1,128}\z/.match?(id) && /\A[0-9a-f]{64}\z/.match?(signature)

    io = request.body
    io.rewind
    bytes = io.read(max_bytes + 1) || "".b
    io.rewind
    return [:content_too_large] if bytes.bytesize > max_bytes

    digest = Digest::SHA256.hexdigest(bytes)
    canonical = ["POST", request.path, timestamp, id, digest].join("\n")
    expected = OpenSSL::HMAC.hexdigest("SHA256", key, canonical)
    return [:unauthorized] unless ActiveSupport::SecurityUtils.secure_compare(expected, signature)

    [:ok, id, digest]
  end
end

class Receipt < ActiveRecord::Base
end

class Counter < ActiveRecord::Base
end

class EventsController < ActionController::API
  def create
    status, id, digest = Bridge.verify(request, key: ENV.fetch("BRIDGE_HMAC_SECRET"))
    return head status unless status == :ok

    result = Receipt.transaction do
      inserted = Receipt.insert({ event_id: id, digest: digest }, unique_by: :event_id)
      if inserted.rows.any?
        # A retry must never increment this counter twice.
        Counter.lock.find(1).increment!(:value)
        :created
      elsif Receipt.find_by!(event_id: id).digest == digest
        :ok
      else
        :conflict
      end
    end
    head result
  rescue ActiveRecord::RecordNotFound
    # The transaction has already rolled back the event claim.
    head :service_unavailable
  end
end
