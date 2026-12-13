//! PostgreSQL publishing for Solid Cable 4.1.0 with encryption disabled.
//! Pass the cable database client and the exact bytes the Rails coder emits.
//! An insert is a transient hint. Never use its result as delivery confirmation.
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use tokio_postgres::{Client, Error};

pub mod lease;
pub mod text;
pub mod wakeups;

/// Mirrors Action Cable's [prefix, name].compact.join(":").
pub fn channel(prefix: Option<&str>, name: &str) -> String {
    match prefix {
        None => name.to_owned(),
        Some(prefix) => format!("{prefix}:{name}"),
    }
}

pub fn channel_hash(channel: &str) -> i64 {
    let digest = Sha256::digest(channel.as_bytes());
    i64::from_be_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

/// Use an idle, autocommit client. Keep broadcasts outside long transactions.
/// Bypasses Rails encryption, instrumentation and automatic trimming.
/// A lost response can mean the insert committed. No automatic retries.
pub async fn publish(
    client: &Client,
    prefix: Option<&str>,
    name: &str,
    payload: &[u8],
) -> Result<u64, Error> {
    let channel = channel(prefix, name);
    client
        .execute(
            "INSERT INTO solid_cable_messages (channel, channel_hash, payload, created_at)
         VALUES ($1, $2, $3, clock_timestamp() AT TIME ZONE 'UTC')",
            &[&channel.as_bytes(), &channel_hash(&channel), &payload],
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rails_vectors() {
        // SolidCable::Message.channel_hash_for, checked again by bin/verify.
        for (prefix, name, expected) in [
            (None, "events", -8780867286240890357),
            (Some("lab"), "events", -6733339167031177445),
            (Some("lab"), "雪", 7144768397439014841),
            (Some(""), "events", -4166758192322007110),
        ] {
            assert_eq!(channel_hash(&channel(prefix, name)), expected);
        }
    }
}
