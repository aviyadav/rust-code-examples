//! Parsing of tiny-redis replies, shared by the in-process `Cache` and the TCP
//! `TinyRedisClient`: the strings `command::execute` returns are exactly the bytes
//! the server writes to the socket (see `src/command.rs` and `src/main.rs`).
//!
//! Reply formats:
//!
//! ```text
//! +OK / +PONG / +<value>   simple string
//! :<integer>               DEL, EXISTS, EXPIRE, TTL, DBSIZE
//! $-1                      GET of a missing or expired key
//! -Error: <message>        the command could not be parsed
//! ```

use std::time::Duration;

/// A parsed reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// `+OK`, `+PONG`, or the value stored under a key (`GET key`).
    Simple(String),
    /// `:1`, `:0`, `:-1`, ...
    Integer(i64),
    /// `$-1` – the key does not exist (or has expired).
    Nil,
}

/// The answer to `TTL key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ttl {
    /// The key does not exist (`-2`).
    Missing,
    /// The key exists but never expires (`-1`).
    NoExpiry,
    /// The key expires in `Duration` (`N`).
    ExpiresIn(Duration),
}

impl Ttl {
    pub fn from_reply(reply: Reply) -> Result<Ttl, ClientError> {
        match reply {
            Reply::Integer(-2) => Ok(Ttl::Missing),
            Reply::Integer(-1) => Ok(Ttl::NoExpiry),
            Reply::Integer(secs) if secs >= 0 => {
                Ok(Ttl::ExpiresIn(Duration::from_secs(secs as u64)))
            }
            other => Err(ClientError::Protocol(format!(
                "unexpected reply to TTL: {other:?}"
            ))),
        }
    }
}

/// Errors the example clients can run into.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("server rejected the command: {0}")]
    Server(String),

    #[error("unexpected reply from server: {0}")]
    Protocol(String),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    Other(String),
}

/// Parses one line of a reply (with or without the trailing newline).
pub fn parse_reply(raw: &str) -> Result<Reply, ClientError> {
    let line = raw.trim_end_matches(['\r', '\n']);

    if let Some(message) = line.strip_prefix("-Error: ") {
        return Err(ClientError::Server(message.to_string()));
    }
    if line == "$-1" {
        return Ok(Reply::Nil);
    }
    if let Some(rest) = line.strip_prefix('+') {
        return Ok(Reply::Simple(rest.to_string()));
    }
    if let Some(rest) = line.strip_prefix(':') {
        return rest
            .parse::<i64>()
            .map(Reply::Integer)
            .map_err(|e| ClientError::Protocol(format!("bad integer reply {line:?}: {e}")));
    }

    Err(ClientError::Protocol(format!("unrecognised reply {raw:?}")))
}

/// Keys and values travel through `Command::parse`, which splits the command line
/// on whitespace. A key or value containing whitespace is therefore rejected (or,
/// for `SET`, misread as the `EX` option). Compact JSON from `serde_json::to_string`
/// never contains whitespace, which is why the examples store JSON values.
pub fn check_token(token: &str) -> Result<(), ClientError> {
    if token.is_empty() || token.split_whitespace().count() != 1 {
        return Err(ClientError::InvalidArgument(format!(
            "keys and values must be a single whitespace-free token, got {token:?} \
             (tip: store compact JSON, e.g. serde_json::to_string)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_reply_shape() {
        assert_eq!(parse_reply("+OK\n").unwrap(), Reply::Simple("OK".into()));
        assert_eq!(
            parse_reply("+hello world\n").unwrap(),
            Reply::Simple("hello world".into())
        );
        assert_eq!(parse_reply(":42\n").unwrap(), Reply::Integer(42));
        assert_eq!(parse_reply(":-1\n").unwrap(), Reply::Integer(-1));
        assert_eq!(parse_reply("$-1\n").unwrap(), Reply::Nil);
        assert!(matches!(
            parse_reply("-Error: unknown command: 'X'\n"),
            Err(ClientError::Server(_))
        ));
        assert!(matches!(
            parse_reply("garbage\n"),
            Err(ClientError::Protocol(_))
        ));
    }

    #[test]
    fn token_validation_rejects_whitespace() {
        assert!(check_token("user:42").is_ok());
        assert!(check_token(r#"{"a":1}"#).is_ok());
        assert!(check_token("a b").is_err());
        assert!(check_token("").is_err());
        assert!(check_token("a\nb").is_err());
    }
}
