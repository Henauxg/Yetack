//! Whether a model server takes requests, as its ready address says.

use std::io;
use std::time::Duration;

use cockpit_protocol::ReadyAddress;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time;

/// How long a server has to answer. One that computes answers for an agent can be slow to.
const ANSWER_TIME: Duration = Duration::from_secs(5);
/// Enough for the first line of any answer.
const STATUS_LINE_BYTES: usize = 1024;

/// What the ready address says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// It answered 200.
    Ready,
    /// It answered something else, as while a model loads.
    NotReady,
    /// Something took the connection and did not answer in time.
    Silent,
    /// Nothing listens there, or the connection broke.
    Nothing,
}

/// Asks `address`, with nothing in the request but the address.
pub(crate) async fn check(address: &ReadyAddress) -> Answer {
    match time::timeout(ANSWER_TIME, status(address)).await {
        Ok(Ok(Some(200))) => Answer::Ready,
        Ok(Ok(Some(_))) => Answer::NotReady,
        Ok(Ok(None) | Err(_)) => Answer::Nothing,
        Err(_) => Answer::Silent,
    }
}

/// The status of the answer. `None` for an answer that is not HTTP's.
async fn status(address: &ReadyAddress) -> io::Result<Option<u16>> {
    let mut stream = TcpStream::connect((address.host(), address.port())).await?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        address.target(),
        address.place()
    );
    stream.write_all(request.as_bytes()).await?;
    let mut line = Vec::new();
    let mut chunk = [0; STATUS_LINE_BYTES];
    while !line.contains(&b'\n') && line.len() < STATUS_LINE_BYTES {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        line.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
    Ok(status_of(&line))
}

/// `200` of `HTTP/1.1 200 OK`.
fn status_of(answer: &[u8]) -> Option<u16> {
    let line = answer.split(|&byte| byte == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut words = line.split_ascii_whitespace();
    let version = words.next()?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    words.next()?.parse::<u16>().ok()
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    async fn listener() -> (TcpListener, ReadyAddress) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let address = ReadyAddress::parse(&format!("http://127.0.0.1:{port}/health")).unwrap();
        (listener, address)
    }

    /// Checks an address that answers `answer`. Returns what it was sent too.
    async fn answered(answer: &'static str) -> (Answer, String) {
        let (listener, address) = listener().await;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut asked = vec![0; 1024];
            let read = stream.read(&mut asked).await.unwrap();
            stream.write_all(answer.as_bytes()).await.unwrap();
            asked.truncate(read);
            String::from_utf8(asked).unwrap()
        });
        let said = check(&address).await;
        (said, server.await.unwrap())
    }

    #[tokio::test]
    async fn only_a_200_is_ready() {
        let (ready, asked) = answered("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
        let (loading, _) = answered("HTTP/1.0 503 Service Unavailable\r\n\r\n").await;
        let (other, _) = answered("SSH-2.0-server 200\r\n").await;
        let (closed, _) = answered("").await;

        assert_eq!(ready, Answer::Ready);
        assert!(asked.starts_with("GET /health HTTP/1.1\r\nHost: 127.0.0.1:"));
        assert_eq!(loading, Answer::NotReady);
        assert_eq!(other, Answer::Nothing);
        assert_eq!(closed, Answer::Nothing);
    }

    #[tokio::test]
    async fn a_port_nothing_listens_on_has_nothing() {
        let (listener, address) = listener().await;
        drop(listener);

        assert_eq!(check(&address).await, Answer::Nothing);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_takes_the_connection_and_says_nothing_is_silent() {
        let (_listener, address) = listener().await;

        assert_eq!(check(&address).await, Answer::Silent);
    }
}
