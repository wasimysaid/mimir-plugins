//! Minimal HTTP/1.1 transport for the example's same-origin JSON and event API.
use super::{CallContext, Remote};
use futures::FutureExt as _;
use wasip3::sockets::types::TcpSocket;

pub(super) fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(super) async fn serve(
    remote: &Remote,
    context: &CallContext,
    socket: TcpSocket,
) -> Result<(), String> {
    let (mut incoming, received) = socket.receive();
    let mut bytes = Vec::new();
    let (method, path, body) = loop {
        let (_, chunk) = incoming.read(Vec::with_capacity(8192)).await;
        if chunk.is_empty() {
            received.await.map_err(error)?;
            return Ok(());
        }
        bytes.extend_from_slice(&chunk);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut request = httparse::Request::new(&mut headers);
        if let httparse::Status::Complete(offset) = request.parse(&bytes).map_err(error)? {
            let length = request
                .headers
                .iter()
                .find(|header| header.name.eq_ignore_ascii_case("content-length"))
                .map(|header| {
                    std::str::from_utf8(header.value)
                        .map_err(error)?
                        .parse::<usize>()
                        .map_err(error)
                })
                .transpose()?
                .unwrap_or(0);
            if bytes.len() >= offset + length {
                break (
                    request.method.unwrap_or("GET").to_string(),
                    request.path.unwrap_or("/").to_string(),
                    bytes[offset..offset + length].to_vec(),
                );
            }
        }
    };
    let (mut outgoing, output) = wasip3::wit_stream::new();
    let sent = socket.send(output);
    if method == "GET" && path.starts_with("/events?id=") {
        let mut events = remote
            .session(path.trim_start_matches("/events?id="))?
            .subscribe()?;
        let header = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n".to_vec();
        if !outgoing.write_all(header).await.is_empty() {
            return Ok(());
        }
        loop {
            let event = futures::select! {
                event = events.next().fuse() => {
                    let Some(event) = event else { break; };
                    event
                }
                chunk = incoming.read(Vec::with_capacity(1024)).fuse() => {
                    if chunk.1.is_empty() { break; }
                    continue;
                }
            };
            let frame = format!(
                "data: {}\n\n",
                serde_json::to_string(&event).map_err(error)?
            );
            if !outgoing.write_all(frame.into_bytes()).await.is_empty() {
                break;
            }
        }
    } else {
        let (status, content_type, payload) =
            if method == "GET" && path.split('?').next() == Some("/") {
                (
                    "200 OK",
                    "text/html; charset=utf-8",
                    include_str!("index.html").to_string(),
                )
            } else if method == "POST" && path == "/api" {
                match remote.request(context, &body).await {
                    Ok(value) => ("200 OK", "application/json", value.to_string()),
                    Err(error) => (
                        "400 Bad Request",
                        "application/json",
                        serde_json::json!({"error":error}).to_string(),
                    ),
                }
            } else {
                ("404 Not Found", "text/plain", "Not found".into())
            };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        outgoing.write_all(response.into_bytes()).await;
    }
    drop(outgoing);
    sent.await.map_err(error)
}
