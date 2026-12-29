use fastwebsockets::{FragmentCollectorRead, Frame, OpCode, WebSocketWrite};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

/// Maximum number of queued WebSocket frames to drain in a single tick.
pub const MAX_DRAIN_PER_TICK: usize = 256;

/// Bounded capacity for per-connection WebSocket frame channels.
pub const WS_FRAME_CHANNEL_CAPACITY: usize = 4096;

pub const HYPERLIQUID_PING_PAYLOAD: &[u8] = br#"{"method":"ping"}"#;
pub const HYPERLIQUID_HEARTBEAT: HeartbeatPolicy = HeartbeatPolicy::ping_after_idle_text(
    HYPERLIQUID_PING_PAYLOAD,
    Duration::from_secs(30),
    Duration::from_secs(30),
);

pub const BYBIT_PING_PAYLOAD: &[u8] = br#"{"op":"ping"}"#;
pub const BYBIT_HEARTBEAT: HeartbeatPolicy = HeartbeatPolicy::periodic_text(
    BYBIT_PING_PAYLOAD,
    Duration::from_secs(20),
    Duration::from_secs(45),
);

pub const OKX_PING_PAYLOAD: &[u8] = b"ping";
pub const OKX_HEARTBEAT: HeartbeatPolicy = HeartbeatPolicy::ping_after_idle_text(
    OKX_PING_PAYLOAD,
    Duration::from_secs(20),
    Duration::from_secs(20),
);

pub const MEXC_PING_PAYLOAD: &[u8] = br#"{"method":"ping"}"#;
pub const MEXC_HEARTBEAT: HeartbeatPolicy = HeartbeatPolicy::periodic_text(
    MEXC_PING_PAYLOAD,
    Duration::from_secs(15),
    Duration::from_secs(45),
);

/// Binance and Coinbase have no ping message of their own. Binance futures ping the client only
/// every three minutes, too long to wait before a dead connection shows.
pub const PING_FRAME_HEARTBEAT: HeartbeatPolicy = HeartbeatPolicy::PingAfterIdle {
    ping: PingPayload::OpCode(b""),
    idle_for: Duration::from_secs(20),
    response_timeout: Duration::from_secs(20),
};

/// Outbound heartbeat payload specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PingPayload {
    Text(&'static [u8]),
    OpCode(&'static [u8]),
}

/// Venue-aware keepalive strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeartbeatPolicy {
    PeriodicClientPing {
        ping: PingPayload,
        every: Duration,
        silence_timeout: Duration,
    },
    PingAfterIdle {
        ping: PingPayload,
        idle_for: Duration,
        response_timeout: Duration,
    },
    ServerDriven {
        silence_timeout: Duration,
    },
}

impl HeartbeatPolicy {
    pub const fn periodic_text(
        payload: &'static [u8],
        every: Duration,
        silence_timeout: Duration,
    ) -> Self {
        Self::PeriodicClientPing {
            ping: PingPayload::Text(payload),
            every,
            silence_timeout,
        }
    }

    pub const fn periodic_opcode(
        payload: &'static [u8],
        every: Duration,
        silence_timeout: Duration,
    ) -> Self {
        Self::PeriodicClientPing {
            ping: PingPayload::OpCode(payload),
            every,
            silence_timeout,
        }
    }

    pub const fn ping_after_idle_text(
        payload: &'static [u8],
        idle_for: Duration,
        response_timeout: Duration,
    ) -> Self {
        Self::PingAfterIdle {
            ping: PingPayload::Text(payload),
            idle_for,
            response_timeout,
        }
    }

    pub const fn server_driven(silence_timeout: Duration) -> Self {
        Self::ServerDriven { silence_timeout }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeartbeatAction {
    SendPing(PingPayload),
    Timeout,
    Wait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeartbeatState {
    Periodic { next_ping: Instant },
    IdleMonitoring,
    IdleAwaitingResponse { deadline: Instant },
    ServerDriven,
}

pub struct WsHeartbeat {
    policy: HeartbeatPolicy,
    last_activity: Instant,
    state: HeartbeatState,
}

impl WsHeartbeat {
    pub fn new(policy: HeartbeatPolicy, now: Instant) -> Self {
        let state = match policy {
            HeartbeatPolicy::PeriodicClientPing { every, .. } => HeartbeatState::Periodic {
                next_ping: now + every,
            },
            HeartbeatPolicy::PingAfterIdle { .. } => HeartbeatState::IdleMonitoring,
            HeartbeatPolicy::ServerDriven { .. } => HeartbeatState::ServerDriven,
        };

        Self {
            policy,
            last_activity: now,
            state,
        }
    }

    pub fn next_deadline(&self) -> Instant {
        match (self.policy, &self.state) {
            (
                HeartbeatPolicy::PeriodicClientPing {
                    silence_timeout, ..
                },
                HeartbeatState::Periodic { next_ping },
            ) => (self.last_activity + silence_timeout).min(*next_ping),
            (HeartbeatPolicy::PingAfterIdle { idle_for, .. }, HeartbeatState::IdleMonitoring) => {
                self.last_activity + idle_for
            }
            (
                HeartbeatPolicy::PingAfterIdle { .. },
                HeartbeatState::IdleAwaitingResponse { deadline },
            ) => *deadline,
            (HeartbeatPolicy::ServerDriven { silence_timeout }, HeartbeatState::ServerDriven) => {
                self.last_activity + silence_timeout
            }
            (
                HeartbeatPolicy::PeriodicClientPing {
                    silence_timeout, ..
                },
                _,
            ) => self.last_activity + silence_timeout,
            (HeartbeatPolicy::PingAfterIdle { idle_for, .. }, _) => self.last_activity + idle_for,
            (HeartbeatPolicy::ServerDriven { silence_timeout }, _) => {
                self.last_activity + silence_timeout
            }
        }
    }

    pub fn deadline_action(&self, now: Instant) -> HeartbeatAction {
        match (self.policy, &self.state) {
            (
                HeartbeatPolicy::PeriodicClientPing {
                    ping,
                    silence_timeout,
                    ..
                },
                HeartbeatState::Periodic { next_ping },
            ) => {
                if now >= self.last_activity + silence_timeout {
                    HeartbeatAction::Timeout
                } else if now >= *next_ping {
                    HeartbeatAction::SendPing(ping)
                } else {
                    HeartbeatAction::Wait
                }
            }
            (
                HeartbeatPolicy::PingAfterIdle { ping, idle_for, .. },
                HeartbeatState::IdleMonitoring,
            ) => {
                if now >= self.last_activity + idle_for {
                    HeartbeatAction::SendPing(ping)
                } else {
                    HeartbeatAction::Wait
                }
            }
            (
                HeartbeatPolicy::PingAfterIdle { .. },
                HeartbeatState::IdleAwaitingResponse { deadline },
            ) => {
                if now >= *deadline {
                    HeartbeatAction::Timeout
                } else {
                    HeartbeatAction::Wait
                }
            }
            (HeartbeatPolicy::ServerDriven { silence_timeout }, HeartbeatState::ServerDriven) => {
                if now >= self.last_activity + silence_timeout {
                    HeartbeatAction::Timeout
                } else {
                    HeartbeatAction::Wait
                }
            }
            _ => HeartbeatAction::Wait,
        }
    }

    pub fn mark_activity(&mut self, now: Instant) {
        self.last_activity = now;
        if matches!(self.state, HeartbeatState::IdleAwaitingResponse { .. }) {
            self.state = HeartbeatState::IdleMonitoring;
        }
    }

    pub fn record_ping_sent(&mut self, now: Instant) {
        match (self.policy, &self.state) {
            (
                HeartbeatPolicy::PeriodicClientPing { every, .. },
                HeartbeatState::Periodic { .. },
            ) => {
                self.state = HeartbeatState::Periodic {
                    next_ping: now + every,
                };
            }
            (
                HeartbeatPolicy::PingAfterIdle {
                    response_timeout, ..
                },
                HeartbeatState::IdleMonitoring,
            ) => {
                self.state = HeartbeatState::IdleAwaitingResponse {
                    deadline: now + response_timeout,
                };
            }
            _ => {}
        }
    }
}

/// Drains up to `max_items` queued messages from a bounded receiver without blocking.
pub fn drain_batch<T>(rx: &mut tokio::sync::mpsc::Receiver<T>, max_items: usize) -> Vec<T> {
    let mut batch = Vec::with_capacity(max_items.min(64));
    while batch.len() < max_items {
        match rx.try_recv() {
            Ok(item) => batch.push(item),
            Err(_) => break,
        }
    }
    batch
}

/// Cancellation-safe WebSocket frame read loop with separated writer half for heartbeat keepalive.
pub async fn run_ws_connection<R, W>(
    mut reader: FragmentCollectorRead<R>,
    mut writer: WebSocketWrite<W>,
    policy: HeartbeatPolicy,
    frame_tx: tokio::sync::mpsc::Sender<Result<Vec<u8>, String>>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut heartbeat = WsHeartbeat::new(policy, Instant::now());

    loop {
        let mut no_control_send =
            |_frame: Frame<'_>| std::future::ready(Ok::<(), std::io::Error>(()));
        let mut read_future = Box::pin(reader.read_frame(&mut no_control_send));

        let outcome = loop {
            let deadline = heartbeat.next_deadline();

            tokio::select! {
                biased;
                result = &mut read_future => break Ok(result),
                _ = tokio::time::sleep_until(deadline) => {
                    match heartbeat.deadline_action(Instant::now()) {
                        HeartbeatAction::SendPing(ping) => {
                            let frame = match ping {
                                PingPayload::Text(p) => Frame::text(fastwebsockets::Payload::Borrowed(p)),
                                PingPayload::OpCode(p) => Frame::new(true, OpCode::Ping, None, fastwebsockets::Payload::Borrowed(p)),
                            };
                            if writer.write_frame(frame).await.is_err() {
                                break Err("Failed to send heartbeat ping");
                            }
                            heartbeat.record_ping_sent(Instant::now());
                        }
                        HeartbeatAction::Timeout => {
                            break Err("Heartbeat timeout (no websocket activity)");
                        }
                        HeartbeatAction::Wait => {}
                    }
                }
            }
        };

        drop(read_future);

        let message = match outcome {
            Ok(Ok(msg)) => msg,
            Ok(Err(err)) => {
                let _ = frame_tx.try_send(Err(format!("Error reading frame: {err}")));
                break;
            }
            Err(reason) => {
                let _ = frame_tx.try_send(Err(reason.to_string()));
                break;
            }
        };

        heartbeat.mark_activity(Instant::now());

        let keep_running = match message.opcode {
            OpCode::Text => match frame_tx.try_send(Ok(message.payload.to_vec())) {
                Ok(()) => true,
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                    log::warn!(
                        "WebSocket frame channel full (capacity {}); disconnecting for clean resync",
                        WS_FRAME_CHANNEL_CAPACITY
                    );
                    false
                }
                Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => false,
            },
            OpCode::Ping => {
                let _ = writer
                    .write_frame(Frame::pong(fastwebsockets::Payload::Owned(
                        message.payload.to_vec(),
                    )))
                    .await;
                true
            }
            OpCode::Close => {
                let _ = writer
                    .write_frame(Frame::close_raw(fastwebsockets::Payload::Owned(
                        message.payload.to_vec(),
                    )))
                    .await;
                let _ = frame_tx.try_send(Err("Connection closed by peer".to_string()));
                false
            }
            _ => true,
        };

        if !keep_running {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::WsConnection;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn test_heartbeat_idle_policy_deadlines_and_actions() {
        let now = Instant::now();
        let mut hb = WsHeartbeat::new(HYPERLIQUID_HEARTBEAT, now);

        // Initially in IdleMonitoring: next deadline is now + 30s
        assert_eq!(hb.next_deadline(), now + Duration::from_secs(30));
        assert_eq!(
            hb.deadline_action(now + Duration::from_secs(10)),
            HeartbeatAction::Wait
        );

        // At 30s idle, it sends a ping
        assert_eq!(
            hb.deadline_action(now + Duration::from_secs(30)),
            HeartbeatAction::SendPing(PingPayload::Text(HYPERLIQUID_PING_PAYLOAD))
        );

        // After recording ping sent, it transitions to awaiting response (deadline: +30s)
        hb.record_ping_sent(now + Duration::from_secs(30));
        assert_eq!(hb.next_deadline(), now + Duration::from_secs(60));

        // If no activity by 60s, it times out
        assert_eq!(
            hb.deadline_action(now + Duration::from_secs(60)),
            HeartbeatAction::Timeout
        );

        // If activity arrives before timeout, it resets back to IdleMonitoring
        hb.mark_activity(now + Duration::from_secs(45));
        assert_eq!(hb.next_deadline(), now + Duration::from_secs(75));
        assert_eq!(
            hb.deadline_action(now + Duration::from_secs(50)),
            HeartbeatAction::Wait
        );
    }

    #[test]
    fn test_drain_batch_caps_at_max() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(512);
        for i in 0..500 {
            tx.try_send(i).unwrap();
        }

        let batch1 = drain_batch(&mut rx, MAX_DRAIN_PER_TICK);
        assert_eq!(batch1.len(), MAX_DRAIN_PER_TICK);
        assert_eq!(batch1[0], 0);
        assert_eq!(batch1[MAX_DRAIN_PER_TICK - 1], 255);

        let batch2 = drain_batch(&mut rx, MAX_DRAIN_PER_TICK);
        assert_eq!(batch2.len(), 500 - MAX_DRAIN_PER_TICK);
        assert_eq!(batch2[0], 256);

        let batch3 = drain_batch(&mut rx, MAX_DRAIN_PER_TICK);
        assert!(batch3.is_empty());
    }

    #[tokio::test]
    async fn test_ws_bounded_channel_disconnects_on_overflow() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let mut ws_client = fastwebsockets::WebSocket::after_handshake(
            tokio::io::join(client_read, client_write),
            fastwebsockets::Role::Client,
        );
        ws_client.set_auto_pong(false);
        let (ws_rx, ws_tx) = ws_client.split(tokio::io::split);
        let reader = FragmentCollectorRead::new(ws_rx);

        let (server_read, server_write) = tokio::io::split(server_io);
        let mut ws_server = fastwebsockets::WebSocket::after_handshake(
            tokio::io::join(server_read, server_write),
            fastwebsockets::Role::Server,
        );

        let (frame_tx, mut frame_rx) = tokio::sync::mpsc::channel(4);

        let io_task = tokio::spawn(run_ws_connection(
            reader,
            ws_tx,
            HYPERLIQUID_HEARTBEAT,
            frame_tx,
        ));

        // Send 6 frames without draining frame_rx: capacity is 4, so the 5th triggers clean exit
        for i in 0..6 {
            let payload = format!(r#"{{"seq":{i}}}"#);
            let _ = ws_server
                .write_frame(Frame::text(fastwebsockets::Payload::Owned(
                    payload.into_bytes(),
                )))
                .await;
        }

        tokio::time::timeout(Duration::from_secs(3), io_task)
            .await
            .expect("run_ws_connection must exit promptly when bounded channel fills")
            .expect("io_task panicked");

        let mut received = 0usize;
        while frame_rx.try_recv().is_ok() {
            received += 1;
        }
        assert_eq!(received, 4, "channel must cap queued frames at capacity");
    }

    type Pipe = tokio::io::DuplexStream;

    /// A connection to a server the test plays, down to the bytes of its frames.
    fn connection(policy: HeartbeatPolicy) -> (WsConnection, Pipe) {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let mut socket =
            fastwebsockets::WebSocket::after_handshake(client, fastwebsockets::Role::Client);
        socket.set_auto_pong(false);
        let (reader, writer) = socket.split(tokio::io::split);
        let reader = FragmentCollectorRead::new(reader);
        (WsConnection::start(reader, writer, policy), server)
    }

    #[tokio::test]
    async fn test_a_read_dropped_in_the_middle_of_a_frame_loses_nothing() {
        let (mut ws, mut server) = connection(PING_FRAME_HEARTBEAT);
        // One text frame of 300 bytes that comes in three pieces, and one after it.
        let mut frame = vec![0x81, 126, 1, 44];
        frame.extend_from_slice(&[b'a'; 300]);
        for piece in [&frame[..3], &frame[3..100]] {
            server.write_all(piece).await.unwrap();
            tokio::select! {
                message = ws.next_text() => panic!("half a frame was taken for {message:?}"),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
        server.write_all(&frame[100..]).await.unwrap();
        server.write_all(&[0x81, 2, b'o', b'k']).await.unwrap();

        assert_eq!(ws.next_text().await.unwrap(), vec![b'a'; 300]);
        assert_eq!(ws.next_text().await.unwrap(), b"ok");
    }

    #[tokio::test(start_paused = true)]
    async fn test_a_silent_network_ends_the_connection() {
        for policy in [
            PING_FRAME_HEARTBEAT,
            BYBIT_HEARTBEAT,
            OKX_HEARTBEAT,
            MEXC_HEARTBEAT,
        ] {
            let (mut ws, _server) = connection(policy);
            let started = Instant::now();
            let ended = tokio::time::timeout(Duration::from_secs(300), ws.next_text()).await;
            assert!(ended.expect("the silence went unnoticed").is_err());
            assert!(started.elapsed() <= Duration::from_secs(46), "{policy:?}");
        }
    }

    #[tokio::test]
    #[ignore = "network: every exchange must answer our pings on a quiet connection"]
    async fn test_exchanges_answer_our_pings() {
        // Nothing is subscribed to, so only the answers keep a connection alive.
        let quick = |ping| HeartbeatPolicy::PingAfterIdle {
            ping,
            idle_for: Duration::from_secs(2),
            response_timeout: Duration::from_secs(4),
        };
        let venues = [
            (
                "stream.binance.com",
                "wss://stream.binance.com/ws/x",
                PingPayload::OpCode(b""),
            ),
            (
                "fstream.binance.com",
                "wss://fstream.binance.com/ws/x",
                PingPayload::OpCode(b""),
            ),
            (
                "dstream.binance.com",
                "wss://dstream.binance.com/ws/x",
                PingPayload::OpCode(b""),
            ),
            (
                "advanced-trade-ws.coinbase.com",
                "/",
                PingPayload::OpCode(b""),
            ),
            (
                "stream.bybit.com",
                "wss://stream.bybit.com/v5/public/linear",
                PingPayload::Text(BYBIT_PING_PAYLOAD),
            ),
            (
                "ws.okx.com",
                "wss://ws.okx.com/ws/v5/public",
                PingPayload::Text(OKX_PING_PAYLOAD),
            ),
            (
                "contract.mexc.com",
                "wss://contract.mexc.com/edge",
                PingPayload::Text(MEXC_PING_PAYLOAD),
            ),
        ];
        let checks = venues.map(|(domain, url, ping)| async move {
            let mut ws = match WsConnection::open(domain, url, quick(ping), &[]).await {
                Ok(ws) => ws,
                Err(e) => return Some(format!("{domain}: {e}")),
            };
            // Coinbase itself closes a connection without subscriptions after 5 seconds.
            let patience = if domain.contains("coinbase") { 4 } else { 14 };
            let end = tokio::time::sleep(Duration::from_secs(patience));
            tokio::pin!(end);
            loop {
                tokio::select! {
                    _ = &mut end => return None,
                    message = ws.next_text() => if let Err(e) = message {
                        return Some(format!("{domain}: {e}"));
                    }
                }
            }
        });
        let failed: Vec<String> = iced_futures::futures::future::join_all(checks)
            .await
            .into_iter()
            .flatten()
            .collect();
        assert!(failed.is_empty(), "{failed:#?}");
    }
}
