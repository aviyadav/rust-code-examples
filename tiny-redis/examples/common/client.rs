//! A minimal TCP client for the tiny-redis text protocol – the way an application
//! that does **not** link the crate talks to a running `server` binary.
//!
//! Protocol recap (see `src/main.rs` and `src/command.rs`):
//!
//! * one command per line, tokens separated by whitespace – so keys and values
//!   must be single whitespace-free tokens (see `reply::check_token`);
//! * the server sends a greeting line when a client connects, which must be
//!   read before the first reply;
//! * every reply is one line, parsed by `reply::parse_reply`.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use super::reply::{check_token, parse_reply, ClientError, Reply, Ttl};

pub struct TinyRedisClient {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

impl TinyRedisClient {
    /// Connects to `addr` (`host:port`) and consumes the server's greeting.
    pub async fn connect(addr: &str) -> Result<Self, ClientError> {
        let stream = TcpStream::connect(addr).await?;
        let (reader, writer) = stream.into_split();
        let mut reader = BufReader::new(reader);

        let mut greeting = String::new();
        reader.read_line(&mut greeting).await?;

        Ok(Self { reader, writer })
    }

    /// `PING` → `PONG`
    pub async fn ping(&mut self) -> Result<String, ClientError> {
        match self.command("PING").await? {
            Reply::Simple(s) => Ok(s),
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to PING: {other:?}"
            ))),
        }
    }

    /// `GET key` → `None` for a missing or expired key.
    pub async fn get(&mut self, key: &str) -> Result<Option<String>, ClientError> {
        check_token(key)?;
        match self.command(&format!("GET {key}")).await? {
            Reply::Simple(value) => Ok(Some(value)),
            Reply::Nil => Ok(None),
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to GET: {other:?}"
            ))),
        }
    }

    /// `SET key value`
    pub async fn set(&mut self, key: &str, value: &str) -> Result<(), ClientError> {
        self.set_ex(key, value, None).await
    }

    /// `SET key value` or `SET key value EX <ttl_secs>`.
    ///
    /// `ttl_secs` is clamped to at least 1: the protocol has no sub-second TTLs and
    /// `EX 0` would store an already-expired key.
    pub async fn set_ex(
        &mut self,
        key: &str,
        value: &str,
        ttl_secs: Option<u64>,
    ) -> Result<(), ClientError> {
        check_token(key)?;
        check_token(value)?;
        let line = match ttl_secs {
            None => format!("SET {key} {value}"),
            Some(secs) => format!("SET {key} {value} EX {}", secs.max(1)),
        };
        match self.command(&line).await? {
            Reply::Simple(s) if s == "OK" => Ok(()),
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to SET: {other:?}"
            ))),
        }
    }

    /// `DEL key` → whether the key existed.
    pub async fn del(&mut self, key: &str) -> Result<bool, ClientError> {
        self.integer_keyed("DEL", key).await.map(|n| n == 1)
    }

    /// `EXISTS key`
    pub async fn exists(&mut self, key: &str) -> Result<bool, ClientError> {
        self.integer_keyed("EXISTS", key).await.map(|n| n == 1)
    }

    /// `EXPIRE key <secs>` → whether the key existed.
    pub async fn expire(&mut self, key: &str, ttl: Duration) -> Result<bool, ClientError> {
        check_token(key)?;
        match self
            .command(&format!("EXPIRE {key} {}", ttl.as_secs().max(1)))
            .await?
        {
            Reply::Integer(n) => Ok(n == 1),
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to EXPIRE: {other:?}"
            ))),
        }
    }

    /// `TTL key`
    pub async fn ttl(&mut self, key: &str) -> Result<Ttl, ClientError> {
        Ttl::from_reply(self.integer_keyed("TTL", key).await.map(Reply::Integer)?)
    }

    /// `DBSIZE`
    pub async fn dbsize(&mut self) -> Result<u64, ClientError> {
        match self.command("DBSIZE").await? {
            Reply::Integer(n) if n >= 0 => Ok(n as u64),
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to DBSIZE: {other:?}"
            ))),
        }
    }

    /// Sends one command line and reads one reply line.
    async fn command(&mut self, line: &str) -> Result<Reply, ClientError> {
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.write_all(b"\n").await?;

        let mut raw = String::new();
        let bytes_read = self.reader.read_line(&mut raw).await?;
        if bytes_read == 0 {
            return Err(ClientError::Other("connection closed by server".into()));
        }
        parse_reply(&raw)
    }

    async fn integer_keyed(&mut self, name: &str, key: &str) -> Result<i64, ClientError> {
        check_token(key)?;
        match self.command(&format!("{name} {key}")).await? {
            Reply::Integer(n) => Ok(n),
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to {name}: {other:?}"
            ))),
        }
    }
}
