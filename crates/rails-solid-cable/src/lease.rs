//! Dedicated PostgreSQL session-level advisory lock shared between Ruby and Rust daemons.
//!
//! Both sides hash the human-readable lock key on the PostgreSQL server via
//! `hashtextextended($1, 0)` so Ruby and Rust never drift on integer lock key encoding.
//! Always connect directly to PostgreSQL (never through a transaction-mode pooler).
use std::{future::poll_fn, io};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_postgres::{Client, Connection, types::ToSql};

pub struct AdvisoryLease<S, T> {
    client: Client,
    connection: Connection<S, T>,
    key: String,
    backend_pid: i32,
}

impl<S, T> AdvisoryLease<S, T>
where
    S: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    /// Try to acquire a session-level advisory lock for `key` on a fresh dedicated connection.
    /// Returns `Ok(None)` when another Ruby or Rust holder currently owns the lock.
    pub async fn try_acquire(
        (client, mut connection): (Client, Connection<S, T>),
        key: &str,
    ) -> io::Result<Option<Self>> {
        if key.is_empty() || key.len() > 256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "advisory lock key must be 1..=256 bytes",
            ));
        }
        let params: &[&(dyn ToSql + Sync)] = &[&key];
        let row = tokio::select! {
            result = client.query_one(
                "SELECT pg_try_advisory_lock(hashtextextended($1::text, 0)), pg_backend_pid()",
                params,
            ) => result.map_err(io::Error::other)?,
            result = &mut connection => {
                result.map_err(io::Error::other)?;
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        };
        let granted: bool = row.get(0);
        if !granted {
            return Ok(None);
        }
        Ok(Some(Self {
            client,
            connection,
            key: key.to_owned(),
            backend_pid: row.get(1),
        }))
    }

    pub fn backend_pid(&self) -> i32 {
        self.backend_pid
    }

    /// Drive the underlying lock session inside the daemon's main `tokio::select!` loop.
    /// Resolves once the PostgreSQL session disconnect or error is observed by the client
    /// (immediate on `pg_terminate_backend` / TCP FIN/RST; bounded by TCP keepalives on
    /// silent network partitions — pair with SQL fencing/generation checks for critical writes).
    pub async fn lost(&mut self) -> io::Error {
        loop {
            match poll_fn(|cx| self.connection.poll_message(cx)).await {
                Some(Ok(_)) => continue,
                Some(Err(err)) => return io::Error::other(err),
                None => return io::ErrorKind::UnexpectedEof.into(),
            }
        }
    }

    /// Explicitly unlock before closing the session on graceful `SIGTERM` shutdown.
    pub async fn release(mut self) -> io::Result<()> {
        let key = self.key;
        let params: &[&(dyn ToSql + Sync)] = &[&key];
        tokio::select! {
            result = self.client.query_one(
                "SELECT pg_advisory_unlock(hashtextextended($1::text, 0))",
                params,
            ) => {
                let _ = result.map_err(io::Error::other)?;
                Ok(())
            }
            result = &mut self.connection => {
                result.map_err(io::Error::other)?;
                Err(io::ErrorKind::UnexpectedEof.into())
            }
        }
    }
}
