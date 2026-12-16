// SPDX-License-Identifier: Apache-2.0
//! Unprivileged in-namespace TCP-to-Unix relay and agent supervisor, and the
//! helper that connects inside a running sandbox.
use std::{io, path::Path};
use tokio::net::{TcpListener, UnixStream};

/// Set to `own` when the agent must reach only the Unix sockets made inside
/// its sandbox (see [`crate::sys::shut_sockets`]), followed by a line for
/// each socket Øphio put there on purpose, which it may reach too. Øphio
/// always sets it, so a value in its own environment never decides.
pub const SOCKETS: &str = "OPHIO_SANDBOX_SOCKETS";

pub async fn forward(listener: TcpListener, socket: &Path) -> io::Result<()> {
    let mut tasks = tokio::task::JoinSet::new();
    let mut backoff = crate::backoff::Backoff::default();
    loop {
        tokio::select! {
            accepted = listener.accept(), if tasks.len() < 128 => {
                // A failed accept, such as a connection reset before it was
                // taken, must not end forwarding for the rest of the turn.
                let Ok((mut tcp, _)) = accepted else {
                    backoff.failed().await;
                    continue;
                };
                backoff.succeeded();
                let path = socket.to_owned();
                tasks.spawn(async move {
                    if let Ok(mut unix) = UnixStream::connect(path).await {
                        let _ = tokio::io::copy_bidirectional(&mut tcp, &mut unix).await;
                    }
                });
            }
            _ = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
}

pub fn main() -> io::Result<i32> {
    let mut args = std::env::args_os().skip(1);
    let mode = args
        .next()
        .ok_or_else(|| io::Error::other("missing shim mode"))?;
    if mode == "connect" {
        return crate::sys::connect_helper(args.collect());
    }
    if mode != "run" {
        return Err(io::Error::other("unknown shim mode"));
    }
    let socket = args
        .next()
        .ok_or_else(|| io::Error::other("missing socket"))?;
    let program = args
        .next()
        .ok_or_else(|| io::Error::other("missing program"))?;
    // What Ophio checked outside must be what was mounted, before the agent sees any of it.
    if let Some(expected) = std::env::var_os(crate::setup::VARIABLE) {
        crate::setup::verify(&expected.to_string_lossy())?;
    }
    let own_sockets = std::env::var_os(SOCKETS).and_then(|value| own_sockets(&value));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let socket = std::path::PathBuf::from(socket);
            let task = if socket == Path::new("-") {
                None
            } else {
                let listener = TcpListener::bind("127.0.0.1:18080").await?;
                Some(tokio::spawn(
                    async move { forward(listener, &socket).await },
                ))
            };
            let mut agent = tokio::process::Command::new(program);
            agent
                .args(args)
                .env_remove(crate::setup::VARIABLE)
                .env_remove(SOCKETS);
            // The forwarding above is this shim's, outside the agent's
            // Landlock domain, so it still reaches Øphio's socket.
            if let Some(given) = own_sockets {
                crate::sys::shut_sockets(&mut agent, given);
            }
            let status = agent.spawn()?.wait().await?;
            if let Some(task) = task {
                task.abort();
            }
            use std::os::unix::process::ExitStatusExt;
            Ok(status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)))
        })
}

/// The sockets an agent may reach besides its own, when [`SOCKETS`] says it
/// must be kept from the rest.
fn own_sockets(value: &std::ffi::OsStr) -> Option<Vec<std::path::PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let mut lines = value.as_bytes().split(|b| *b == b'\n');
    (lines.next()? == b"own").then(|| {
        lines
            .filter(|line| !line.is_empty())
            .map(|line| std::ffi::OsStr::from_bytes(line).into())
            .collect()
    })
}

/// [`SOCKETS`]'s value for an agent kept to its own sockets and `given`.
/// A socket whose name has a line break in it can't be named there and is
/// left out.
pub(crate) fn sockets_value<'a>(given: impl IntoIterator<Item = &'a Path>) -> String {
    let mut value = String::from("own");
    for path in given {
        if let Some(path) = path.to_str().filter(|p| !p.contains('\n')) {
            value.push('\n');
            value.push_str(path);
        }
    }
    value
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sockets_an_agent_is_kept_to_go_through_its_environment() {
        use std::path::{Path, PathBuf};
        let value = super::sockets_value([Path::new("/run/a.sock"), Path::new("/x\ny")]);
        assert_eq!(value, "own\n/run/a.sock");
        assert_eq!(
            super::own_sockets(value.as_ref()),
            Some(vec![PathBuf::from("/run/a.sock")])
        );
        assert_eq!(super::own_sockets("own".as_ref()), Some(vec![]));
        assert_eq!(super::own_sockets("".as_ref()), None);
        assert_eq!(super::own_sockets("owned".as_ref()), None);
    }

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn forwards_both_directions_and_half_close() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("socket");
        let unix = tokio::net::UnixListener::bind(&socket).unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = tcp.local_addr().unwrap();
        let forwarder = tokio::spawn(async move { forward(tcp, &socket).await });
        let server = tokio::spawn(async move {
            let (mut connection, _) = unix.accept().await.unwrap();
            let mut message = Vec::new();
            connection.read_to_end(&mut message).await.unwrap();
            connection.write_all(&message).await.unwrap();
        });
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        client.write_all(b"hello relay").await.unwrap();
        client.shutdown().await.unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).await.unwrap();
        assert_eq!(response, b"hello relay");
        server.await.unwrap();
        forwarder.abort();
    }
    #[test]
    fn keeps_forwarding_after_running_out_of_descriptors() {
        if !crate::backoff::exhaustion::alone(
            "shim::tests::keeps_forwarding_after_running_out_of_descriptors",
        ) {
            return;
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let dir = tempfile::tempdir().unwrap();
                let socket = dir.path().join("socket");
                let unix = tokio::net::UnixListener::bind(&socket).unwrap();
                let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = tcp.local_addr().unwrap();
                let forwarder = tokio::spawn(async move { forward(tcp, &socket).await });
                let server = tokio::spawn(async move {
                    let (mut connection, _) = unix.accept().await.unwrap();
                    let mut message = Vec::new();
                    connection.read_to_end(&mut message).await.unwrap();
                    connection.write_all(&message).await.unwrap();
                });
                // One descriptor is left for this end of the connection.
                let mut filler = crate::backoff::exhaustion::every_descriptor();
                filler.pop();
                let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
                client.write_all(b"hello again").await.unwrap();
                client.shutdown().await.unwrap();
                // The forwarder tries to take the connection and has no
                // descriptor to give it.
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                drop(filler);
                let mut response = Vec::new();
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    client.read_to_end(&mut response),
                )
                .await
                .unwrap()
                .unwrap();
                assert_eq!(response, b"hello again");
                server.await.unwrap();
                forwarder.abort();
            });
    }
}
