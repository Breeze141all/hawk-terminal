use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::adapter::AdapterError;
use crate::adapter::ws::{HeartbeatPolicy, WS_FRAME_CHANNEL_CAPACITY, run_ws_connection};
use bytes::Bytes;
use fastwebsockets::{FragmentCollector, Frame, Payload};
use http_body_util::Empty;
use hyper::{
    Request,
    header::{CONNECTION, UPGRADE},
    upgrade::Upgraded,
};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, pki_types::ServerName},
};

/// Longest wait for a connection with its handshakes, which would otherwise have no end on a
/// network that drops packets.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

pub enum State {
    Disconnected,
    Connected(WsConnection),
}

/// A market data connection read by a task of its own, which also answers pings, keeps the
/// connection alive and ends it when nothing comes any more.
///
/// `next_text` can be dropped at any moment, as `tokio::select!` does with it. A frame read
/// straight from the socket cannot: what has been read of it would be lost, and the rest taken
/// for the next frame.
pub struct WsConnection {
    messages: tokio::sync::mpsc::Receiver<Result<Vec<u8>, String>>,
    task: tokio::task::JoinHandle<()>,
}

impl WsConnection {
    /// Connects and sends `subscriptions`, one text message each.
    pub async fn open(
        domain: &str,
        url: &str,
        policy: HeartbeatPolicy,
        subscriptions: &[String],
    ) -> Result<Self, AdapterError> {
        let connecting = async {
            let (reader, mut writer) = connect_ws_split(domain, url).await?;
            for message in subscriptions {
                writer
                    .write_frame(Frame::text(Payload::Borrowed(message.as_bytes())))
                    .await
                    .map_err(|e| {
                        AdapterError::WebsocketError(format!("Failed subscribing: {e}"))
                    })?;
            }
            Ok::<_, AdapterError>((reader, writer))
        };
        let (reader, writer) = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .map_err(|_| AdapterError::WebsocketError("Connecting timed out".to_string()))??;
        Ok(Self::start(reader, writer, policy))
    }

    pub(crate) fn start<R, W>(
        reader: FragmentCollectorRead<R>,
        writer: WebSocketWrite<W>,
        policy: HeartbeatPolicy,
    ) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, messages) = tokio::sync::mpsc::channel(WS_FRAME_CHANNEL_CAPACITY);
        let task = tokio::spawn(run_ws_connection(reader, writer, policy, tx));
        Self { messages, task }
    }

    /// The next text message, or why the connection ended.
    pub async fn next_text(&mut self) -> Result<Vec<u8>, String> {
        self.messages
            .recv()
            .await
            .unwrap_or_else(|| Err("Connection ended".to_string()))
    }
}

impl Drop for WsConnection {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub use fastwebsockets::{FragmentCollectorRead, WebSocketWrite};
use tokio::io::{AsyncRead, AsyncWrite, ReadHalf, WriteHalf};

pub type WsReader = FragmentCollectorRead<ReadHalf<TokioIo<Upgraded>>>;
pub type WsWriter = WebSocketWrite<WriteHalf<TokioIo<Upgraded>>>;

pub(crate) static TLS_CONNECTOR: LazyLock<TlsConnector> = LazyLock::new(|| {
    let root_store = tokio_rustls::rustls::RootCertStore::from_iter(
        webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
    );

    let config = ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_no_client_auth();

    TlsConnector::from(Arc::new(config))
});

/// The bare socket. For market streams use `WsConnection`, which notices a dead network and
/// whose reads can be cancelled.
pub async fn connect_ws(
    domain: &str,
    url: &str,
) -> Result<
    fastwebsockets::FragmentCollector<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>,
    AdapterError,
> {
    let tcp_stream = setup_tcp(domain).await?;
    let tls_stream = upgrade_to_tls(domain, tcp_stream).await?;

    upgrade_to_websocket(domain, tls_stream, url).await
}

pub async fn connect_ws_split(
    domain: &str,
    url: &str,
) -> Result<(WsReader, WsWriter), AdapterError> {
    let tcp_stream = setup_tcp(domain).await?;
    let tls_stream = upgrade_to_tls(domain, tcp_stream).await?;

    let req: Request<Empty<Bytes>> = Request::builder()
        .method("GET")
        .uri(request_target(url))
        .header("Host", domain)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "upgrade")
        .header(
            "Sec-WebSocket-Key",
            fastwebsockets::handshake::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13")
        .body(Empty::<Bytes>::new())
        .map_err(|e| AdapterError::WebsocketError(e.to_string()))?;

    let (ws, _) = fastwebsockets::handshake::client(&SpawnExecutor, req, tls_stream)
        .await
        .map_err(|e| AdapterError::WebsocketError(e.to_string()))?;

    let (mut ws_reader, writer) = ws.split(tokio::io::split);
    ws_reader.set_auto_pong(false);
    ws_reader.set_auto_close(false);
    let reader = FragmentCollectorRead::new(ws_reader);
    Ok((reader, writer))
}

/// The path of a `wss://` address: what a handshake asks a server for. MEXC answers the whole
/// address with "400 Bad Request".
fn request_target(url: &str) -> &str {
    match url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("/", |path| &rest[path..]),
        None => url,
    }
}

struct SpawnExecutor;

impl<Fut> hyper::rt::Executor<Fut> for SpawnExecutor
where
    Fut: std::future::Future + Send + 'static,
    Fut::Output: Send + 'static,
{
    fn execute(&self, fut: Fut) {
        tokio::task::spawn(fut);
    }
}

async fn setup_tcp(domain: &str) -> Result<TcpStream, AdapterError> {
    let addr = format!("{domain}:443");
    TcpStream::connect(&addr)
        .await
        .map_err(|e| AdapterError::WebsocketError(e.to_string()))
}

async fn upgrade_to_tls(
    domain: &str,
    tcp_stream: TcpStream,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, AdapterError> {
    let server_name = ServerName::try_from(domain.to_owned())
        .map_err(|_| AdapterError::ParseError("invalid dnsname".to_string()))?;

    TLS_CONNECTOR
        .connect(server_name, tcp_stream)
        .await
        .map_err(|e| AdapterError::WebsocketError(e.to_string()))
}

async fn upgrade_to_websocket(
    domain: &str,
    tls_stream: tokio_rustls::client::TlsStream<TcpStream>,
    url: &str,
) -> Result<FragmentCollector<TokioIo<Upgraded>>, AdapterError> {
    let req: Request<Empty<Bytes>> = Request::builder()
        .method("GET")
        .uri(request_target(url))
        .header("Host", domain)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "upgrade")
        .header(
            "Sec-WebSocket-Key",
            fastwebsockets::handshake::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13")
        .body(Empty::<Bytes>::new())
        .map_err(|e| AdapterError::WebsocketError(e.to_string()))?;

    let (ws, _) = fastwebsockets::handshake::client(&SpawnExecutor, req, tls_stream)
        .await
        .map_err(|e| AdapterError::WebsocketError(e.to_string()))?;

    Ok(FragmentCollector::new(ws))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_handshake_asks_for_the_path_only() {
        for (url, target) in [
            ("wss://contract.mexc.com/edge", "/edge"),
            (
                "wss://fstream.binance.com/market/stream?streams=btcusdt@aggTrade",
                "/market/stream?streams=btcusdt@aggTrade",
            ),
            ("wss://example.com", "/"),
            ("/", "/"),
        ] {
            assert_eq!(request_target(url), target);
        }
    }
}
