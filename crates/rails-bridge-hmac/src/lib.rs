//! Sign a POST to a fixed, query-free Rails endpoint. Use a dedicated random key.
//! See the matching Ruby verifier and transactional deduplication example.
#![forbid(unsafe_code)]

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// The body must be sent byte for byte, including any trailing newline.
/// The recipient also checks the timestamp and claims event_id in its database.
pub fn sign(
    key: &[u8],
    path: &str,
    timestamp: u64,
    event_id: &str,
    body: &[u8],
) -> Result<String, &'static str> {
    if key.len() < 32 {
        return Err("bridge key must contain at least 32 bytes");
    }
    if !path.starts_with('/')
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b))
    {
        return Err("expected a static ASCII path without a query");
    }
    if !(1..=128).contains(&event_id.len())
        || !event_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err("invalid event ID");
    }
    let digest = Sha256::digest(body);
    let canonical = format!("POST\n{path}\n{timestamp}\n{event_id}\n{digest:x}");
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts variable length keys");
    mac.update(canonical.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_openssl_vector() {
        assert_eq!(
            sign(
                &[b'x'; 32],
                "/events",
                1700000000,
                "demo-1",
                "{\"text\":\"雪\"}\n".as_bytes()
            )
            .unwrap(),
            "61a37b98ec2e0aa807488a45d06925812112e80bfb193984ea6454bf15d2c55f"
        );
    }

    #[test]
    fn reject_ambiguous_fields_and_missing_key() {
        for (path, id) in [
            ("/events?x=y", "one"),
            ("/events\n", "one"),
            ("/events", "a\nb"),
            ("/events", ""),
        ] {
            assert!(sign(&[1; 32], path, 0, id, b"").is_err());
        }
        assert!(sign(b"", "/events", 0, "one", b"").is_err());
    }
}
