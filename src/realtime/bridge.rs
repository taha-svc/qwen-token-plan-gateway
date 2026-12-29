//! One realtime session: pumps events between the client's socket and Token Plan's through a
//! [`Translator`], records usage, and ends the session at its deadline.
//!
//! A single loop serves both directions. Each send is awaited before the next read, so a slow
//! client slows reading from Token Plan (TCP backpressure) instead of growing a buffer.

use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message as UpMessage;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::registry::OpenSession;
use super::translate::{self, Out, Translator};
use crate::auth::KeyLabel;
use crate::state::{AppState, kind};
use crate::upstream::RealtimeSocket;

/// How often session time is written to the ledger and Token Plan is pinged.
const TICK: Duration = Duration::from_secs(30);

pub struct Bridge {
    pub state: AppState,
    pub label: KeyLabel,
    pub translator: Translator,
    /// Token Plan's `session.created`, read before the upgrade.
    pub first: String,
    /// A client secret's session settings, applied as the first `session.update`.
    pub initial_update: Option<Value>,
    pub max_duration: Duration,
    /// For the expiry message: the limit that `max_duration` came from.
    pub expiry_reason: String,
    pub open: OpenSession,
}

enum End {
    ClientClosed,
    UpstreamClosed(Option<String>),
    Expired,
}

impl Bridge {
    pub async fn run(mut self, mut client: WebSocket, mut upstream: RealtimeSocket) {
        let started = Instant::now();
        let mut recorded = Duration::ZERO;
        let deadline = tokio::time::sleep(self.max_duration);
        tokio::pin!(deadline);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + TICK, TICK);
        let mut tokens = 0u64;

        let first = self.translator.upstream_event(&self.first);
        let mut end = self.deliver(first, &mut client, &mut upstream).await.err();
        if end.is_none()
            && let Some(update) = self.initial_update.take()
        {
            let out = self.translator.client_event(&update.to_string());
            end = self.deliver(out, &mut client, &mut upstream).await.err();
        }

        let end = match end {
            Some(end) => end,
            None => loop {
                tokio::select! {
                    msg = client.recv() => match msg {
                        Some(Ok(Message::Text(text))) => {
                            let out = self.translator.client_event(text.as_str());
                            if let Err(end) = self.deliver(out, &mut client, &mut upstream).await {
                                break end;
                            }
                        }
                        Some(Ok(Message::Binary(_))) => {
                            let err = translate::error(
                                "invalid_event",
                                "binary frames are not supported; send JSON text events",
                                None,
                                None,
                            );
                            if let Err(end) = self.deliver(Out { client: vec![err], ..Out::default() }, &mut client, &mut upstream).await {
                                break end;
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break End::ClientClosed,
                        Some(Ok(_)) => {}
                    },
                    msg = upstream.next() => match msg {
                        Some(Ok(UpMessage::Text(text))) => {
                            let out = self.translator.upstream_event(text.as_str());
                            if let Some(total) = out.usage.as_ref().and_then(|u| u["total_tokens"].as_u64()) {
                                tokens += total;
                                self.state.record(&self.label, kind::REALTIME_TOKENS, total as f64).await;
                            }
                            if let Err(end) = self.deliver(out, &mut client, &mut upstream).await {
                                break end;
                            }
                        }
                        Some(Ok(UpMessage::Close(frame))) => {
                            let abnormal = frame.as_ref().filter(|f| f.code != CloseCode::Normal);
                            break End::UpstreamClosed(abnormal.map(|f| format!("{} {}", u16::from(f.code), f.reason)));
                        }
                        Some(Err(e)) => break End::UpstreamClosed(Some(e.to_string())),
                        None => break End::UpstreamClosed(Some("connection lost".into())),
                        Some(Ok(_)) => {}
                    },
                    () = &mut deadline => break End::Expired,
                    _ = tick.tick() => {
                        self.record_time(started, &mut recorded).await;
                        if upstream.send(UpMessage::Ping(Default::default())).await.is_err() {
                            break End::UpstreamClosed(Some("ping failed".into()));
                        }
                    }
                }
            },
        };

        self.finish(end, &mut client, &mut upstream).await;
        self.record_time(started, &mut recorded).await;
        let (audio_in, audio_out) = self.translator.audio_seconds();
        tracing::info!(
            key = %self.label.0,
            seconds = started.elapsed().as_secs(),
            audio_in_seconds = format!("{audio_in:.1}"),
            audio_out_seconds = format!("{audio_out:.1}"),
            tokens,
            "realtime session ended"
        );
        drop(self.open);
    }

    /// Sends Token Plan's events first (they were caused by the client), then the client's.
    async fn deliver(&self, out: Out, client: &mut WebSocket, upstream: &mut RealtimeSocket) -> Result<(), End> {
        for event in out.upstream {
            upstream
                .send(UpMessage::Text(event.to_string().into()))
                .await
                .map_err(|e| End::UpstreamClosed(Some(e.to_string())))?;
        }
        for event in out.client {
            client
                .send(Message::Text(event.to_string().into()))
                .await
                .map_err(|_| End::ClientClosed)?;
        }
        Ok(())
    }

    async fn finish(&self, end: End, client: &mut WebSocket, upstream: &mut RealtimeSocket) {
        let (notice, code) = match end {
            End::ClientClosed => (None, axum::extract::ws::close_code::NORMAL),
            End::UpstreamClosed(None) => (None, axum::extract::ws::close_code::NORMAL),
            End::UpstreamClosed(Some(why)) => {
                tracing::warn!(key = %self.label.0, why, "realtime: Token Plan ended the session");
                (
                    Some(translate::server_error(
                        "upstream_closed",
                        &format!("Token Plan ended the session: {why}"),
                    )),
                    axum::extract::ws::close_code::ERROR,
                )
            }
            End::Expired => (
                Some(translate::server_error("session_expired", &self.expiry_reason)),
                axum::extract::ws::close_code::NORMAL,
            ),
        };
        if let Some(event) = notice {
            let _ = client.send(Message::Text(event.to_string().into())).await;
        }
        let _ = client
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: "".into(),
            })))
            .await;
        let _ = upstream.close(None).await;
    }

    async fn record_time(&self, started: Instant, recorded: &mut Duration) {
        let elapsed = started.elapsed();
        let new = elapsed.saturating_sub(*recorded);
        if new.as_millis() > 0 {
            self.state
                .record(&self.label, kind::REALTIME_SECONDS, new.as_secs_f64())
                .await;
            *recorded = elapsed;
        }
    }
}
