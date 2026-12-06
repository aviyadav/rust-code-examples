//! Starts the real tiny-redis command loop on an in-process TCP listener.
//!
//! `src/main.rs` owns the `server` binary and is not importable, so an example that
//! needs a server without asking the reader to open a second terminal reproduces the
//! same accept loop here. It uses the identical `command::parse` + `command::execute`
//! path as the real server, so clients cannot tell the difference.

use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use tiny_redis::command::{self, Command};
use tiny_redis::storage::Store;

/// Binds `addr` (so a busy port fails immediately) and serves connections in a
/// background task until the runtime shuts down.
pub async fn start(addr: &str, store: Store) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    tokio::spawn(async move {
        loop {
            let (socket, _) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(e) => {
                    eprintln!("[server] accept failed: {e}");
                    continue;
                }
            };
            let store = Arc::clone(&store);
            tokio::spawn(async move {
                if let Err(e) = handle_connection(socket, store).await {
                    eprintln!("[server] connection error: {e}");
                }
            });
        }
    });
    Ok(())
}

/// Same contract as `handle_connection` in `src/main.rs`, minus the logging.
async fn handle_connection(socket: TcpStream, store: Store) -> std::io::Result<()> {
    let (reader, mut writer) = socket.into_split();
    let mut reader = BufReader::new(reader);
    let mut line = String::new();

    writer.write_all(b"+Welcome to Tiny Redis.\n").await?;

    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(()); // client disconnected
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (is_quit, response) = match Command::parse(trimmed) {
            Ok(cmd) => {
                let is_quit = cmd == Command::Quit;
                (is_quit, command::execute(cmd, &store).await)
            }
            Err(e) => (false, format!("-Error: {e}\n")),
        };

        writer.write_all(response.as_bytes()).await?;

        if is_quit {
            return Ok(());
        }
    }
}
