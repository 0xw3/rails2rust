//! Optional PostgreSQL wake-ups for durable application state.
//! Independent of Solid Cable's own polling loop.
use std::{future::poll_fn, io, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_postgres::{AsyncMessage, Client, Connection};

/// Validate an unquoted PostgreSQL notification channel identifier.
pub fn valid_channel_ident(channel: &str) -> bool {
    let bytes = channel.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && (bytes[0].is_ascii_lowercase() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// Each successful call takes ownership of one fresh, dedicated connection.
/// Reload authoritative state immediately on return and after each wait.
/// On error discard the session, reconnect with backoff and repeat from listen.
pub struct Wakeups<S, T> {
    _client: Client,
    connection: Connection<S, T>,
    channel: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Wake {
    Notification,
    Timer,
}

impl<S, T> Wakeups<S, T>
where
    S: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    pub async fn listen(
        (client, mut connection): (Client, Connection<S, T>),
        channel: &str,
    ) -> io::Result<Self> {
        if !valid_channel_ident(channel) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid PostgreSQL LISTEN channel identifier",
            ));
        }
        let sql = format!("LISTEN {channel}");
        // Drive the socket until the server acknowledges the autocommit LISTEN.
        tokio::select! {
            result = client.batch_execute(&sql) => result.map_err(io::Error::other)?,
            result = &mut connection => {
                result.map_err(io::Error::other)?;
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(Self {
            _client: client,
            connection,
            channel: channel.to_owned(),
        })
    }

    pub async fn wait(&mut self, fallback: Duration) -> io::Result<Wake> {
        let expected = self.channel.as_str();
        let notification = async {
            loop {
                match poll_fn(|cx| self.connection.poll_message(cx)).await {
                    Some(Ok(AsyncMessage::Notification(msg))) if msg.channel() == expected => {
                        return Ok(Wake::Notification);
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(err)) => return Err(io::Error::other(err)),
                    None => return Err(io::ErrorKind::UnexpectedEof.into()),
                }
            }
        };
        tokio::time::timeout(fallback, notification)
            .await
            .unwrap_or(Ok(Wake::Timer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_pg_channel_identifiers() {
        assert!(valid_channel_ident("rails2rust_changed"));
        assert!(valid_channel_ident("_state_v2"));
        assert!(!valid_channel_ident(""));
        assert!(!valid_channel_ident("1leading_digit"));
        assert!(!valid_channel_ident("UpperCase"));
        assert!(!valid_channel_ident("bad; DROP TABLE x"));
        assert!(!valid_channel_ident(&"a".repeat(64)));
    }
}
