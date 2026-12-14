//! `D-022` live replacement-pair provider backed by `swd`'s `POST /v1/devices/screen/replace`
//! endpoint.
//!
//! Replaces both mutually-pinned QUIC legs (`VO` control + `VI` media) under the existing grant
//! without widening permissions or minting a new session. Dropping an in-flight establishment
//! future or cancelling the owning [`Attempt`] immediately cancels the broker RPC and closes any
//! candidate QUIC endpoints/sessions.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use plugged_in_media::now_monotonic_us;
use plugged_in_platform::{BufferProfile, NetworkCoordinator, TrafficClass};
use plugged_in_protocol::{CarrierTier, PinScheme};
use plugged_in_session::{
    BindLegRole, LegSession, PinnedViewerConfig, RECOVERY_PER_ATTEMPT_TIMEOUT, RecoveryError,
    ReplacementFuture, ReplacementLegPair, ReplacementPairProvider, ReplacementPairRequest,
    SessionRecoveryConfig, dial_pinned_leg_with_scope_ids, generate_session_binding_token,
};
use plugged_in_transport::{
    APP_CLOSE_SUPERSEDED, PathKind, PeerSession, QuicPeer, SessionRole, is_link_local_socket_addr,
    preferred_wildcard_bind_ip,
};
use serde_json::json;
use tokio::sync::watch;

use super::attempt::Attempt;
#[cfg(test)]
use super::recovery_rpc::{ReplaceRpcError, classify_replace_http_error};
use super::recovery_rpc::{ScreenReplaceTransport, SwdUnixReplaceTransport, parse_replace_answer};

/// Closes candidate QUIC endpoints if the replacement future is dropped or fails before handoff.
struct PeersGuard {
    control: Option<Arc<QuicPeer>>,
    media: Option<Arc<QuicPeer>>,
}

impl PeersGuard {
    fn new(control: Arc<QuicPeer>, media: Arc<QuicPeer>) -> Self {
        Self {
            control: Some(control),
            media: Some(media),
        }
    }

    fn take(&mut self) -> Option<(Arc<QuicPeer>, Arc<QuicPeer>)> {
        Some((self.control.take()?, self.media.take()?))
    }
}

impl Drop for PeersGuard {
    fn drop(&mut self) {
        if let Some(c) = self.control.take() {
            c.close();
        }
        if let Some(m) = self.media.take() {
            m.close();
        }
    }
}

/// Closes dialed candidate sessions if cancellation wins right before handoff.
struct SessionsGuard {
    control: Option<PeerSession>,
    media: Option<PeerSession>,
}

impl SessionsGuard {
    fn new(control: PeerSession, media: PeerSession) -> Self {
        Self {
            control: Some(control),
            media: Some(media),
        }
    }

    fn take(&mut self) -> Option<(PeerSession, PeerSession)> {
        Some((self.control.take()?, self.media.take()?))
    }
}

impl Drop for SessionsGuard {
    fn drop(&mut self) {
        if let Some(c) = self.control.take()
            && !c.is_closed()
        {
            c.close_with_reason(APP_CLOSE_SUPERSEDED, b"cancelled");
        }
        if let Some(m) = self.media.take()
            && !m.is_closed()
        {
            m.close_with_reason(APP_CLOSE_SUPERSEDED, b"cancelled");
        }
    }
}

/// Viewer-side [`ReplacementPairProvider`] backed by `swd`'s `POST /v1/devices/screen/replace`.
pub(crate) struct SwdReplacementProvider {
    session_id: String,
    custody_generation: u64,
    peer_daemon: String,
    pin_scheme: PinScheme,
    network: Arc<NetworkCoordinator>,
    attempt: Arc<Attempt>,
    transport: Arc<dyn ScreenReplaceTransport>,
    committed_generation: AtomicU64,
    cancelled: watch::Sender<bool>,
}

impl SwdReplacementProvider {
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the exact immutable custody parameters bound to one viewer attempt"
    )]
    pub(crate) fn attach_to_config(
        cfg: &mut PinnedViewerConfig,
        session_id: String,
        peer_daemon: String,
        pin_scheme: PinScheme,
        network: Arc<NetworkCoordinator>,
        attempt: Arc<Attempt>,
        socket_path: String,
        context: Option<String>,
    ) -> Arc<Self> {
        let provider = Self::new_unix(
            session_id.clone(),
            attempt.id,
            peer_daemon,
            pin_scheme,
            network,
            Arc::clone(&attempt),
            socket_path,
            context,
        );
        let mut session_recovery = SessionRecoveryConfig::new(
            session_id,
            attempt.id,
            Arc::clone(&provider) as Arc<dyn ReplacementPairProvider>,
        );
        session_recovery.enabled = true;
        cfg.recovery = Some(session_recovery);
        provider
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the exact immutable custody parameters bound to one viewer attempt"
    )]
    pub(crate) fn new_unix(
        session_id: String,
        custody_generation: u64,
        peer_daemon: String,
        pin_scheme: PinScheme,
        network: Arc<NetworkCoordinator>,
        attempt: Arc<Attempt>,
        socket_path: String,
        context: Option<String>,
    ) -> Arc<Self> {
        Self::with_transport(
            session_id,
            custody_generation,
            peer_daemon,
            pin_scheme,
            network,
            attempt,
            Arc::new(SwdUnixReplaceTransport::new(socket_path, context)),
        )
    }

    pub(crate) fn with_transport(
        session_id: String,
        custody_generation: u64,
        peer_daemon: String,
        pin_scheme: PinScheme,
        network: Arc<NetworkCoordinator>,
        attempt: Arc<Attempt>,
        transport: Arc<dyn ScreenReplaceTransport>,
    ) -> Arc<Self> {
        let already_cancelled = attempt.cancelled();
        let (cancelled, _) = watch::channel(already_cancelled);
        let provider = Arc::new(Self {
            session_id,
            custody_generation,
            peer_daemon,
            pin_scheme,
            network,
            attempt: Arc::clone(&attempt),
            transport,
            committed_generation: AtomicU64::new(1),
            cancelled,
        });
        let weak = Arc::downgrade(&provider);
        attempt.set_cancel_hook(Arc::new(move || {
            if let Some(p) = weak.upgrade() {
                p.cancel();
            }
        }));
        provider
    }

    fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow() || self.attempt.cancelled()
    }

    fn scope_ids_for(&self, candidates: &[(SocketAddr, PathKind)]) -> Vec<u32> {
        if candidates
            .iter()
            .any(|(addr, _)| is_link_local_socket_addr(*addr))
        {
            self.network.active_lan_ipv6_scope_ids()
        } else {
            Vec::new()
        }
    }

    async fn establish_inner(
        &self,
        request: ReplacementPairRequest,
    ) -> Result<ReplacementLegPair, RecoveryError> {
        if self.is_cancelled() {
            return Err(RecoveryError::Terminal("screen session cancelled".into()));
        }
        if self.session_id.is_empty()
            || request.session_id != self.session_id
            || request.custody_generation != self.custody_generation
        {
            return Err(RecoveryError::Terminal(
                "replacement session or custody generation mismatch".into(),
            ));
        }
        let committed = self.committed_generation.load(Ordering::Acquire);
        if request.next_pair_generation < 2 || request.next_pair_generation <= committed {
            return Err(RecoveryError::Terminal(
                "stale replacement pair_generation".into(),
            ));
        }
        let budget = request.deadline.min(RECOVERY_PER_ATTEMPT_TIMEOUT);
        if budget.is_zero() {
            return Err(RecoveryError::Transient(
                "replacement attempt deadline expired".into(),
            ));
        }
        let started_us = now_monotonic_us();
        let remaining = || {
            let elapsed = Duration::from_micros(now_monotonic_us().saturating_sub(started_us));
            budget.saturating_sub(elapsed)
        };

        let token = generate_session_binding_token().map_err(|_| {
            RecoveryError::Terminal("failed to generate replacement binding token".into())
        })?;
        let bind = SocketAddr::new(preferred_wildcard_bind_ip(), 0);
        let control_peer = Arc::new(
            QuicPeer::bind_client_only(bind, TrafficClass::InteractiveVoice, BufferProfile::Input)
                .map_err(|e| RecoveryError::Transient(format!("control bind failed: {e}")))?,
        );
        let media_peer = Arc::new(
            QuicPeer::bind_client_only(bind, TrafficClass::InteractiveVideo, BufferProfile::Media)
                .map_err(|e| {
                    control_peer.close();
                    RecoveryError::Transient(format!("media bind failed: {e}"))
                })?,
        );
        if control_peer.node_id() == media_peer.node_id() {
            control_peer.close();
            media_peer.close();
            return Err(RecoveryError::Terminal(
                "fresh viewer control and media pins collided".into(),
            ));
        }
        let mut peers_guard = PeersGuard::new(Arc::clone(&control_peer), Arc::clone(&media_peer));

        let payload = json!({
            "peer": self.peer_daemon,
            "session_id": request.session_id,
            "pair_generation": request.next_pair_generation,
            "viewer_node_id": control_peer.node_id().to_hex(),
            "viewer_media_node_id": media_peer.node_id().to_hex(),
            "session_binding_token": token,
            "pin_scheme": self.pin_scheme.as_str(),
            "direction": "viewer_dials_host",
            "control_candidates": [],
            "media_candidates": [],
        });

        let rpc_budget = remaining();
        if rpc_budget.is_zero() {
            return Err(RecoveryError::Transient(
                "replacement budget exhausted before signaling".into(),
            ));
        }
        let raw_answer = self
            .transport
            .post_replace(payload, rpc_budget)
            .await
            .map_err(RecoveryError::from)?;

        if self.is_cancelled() {
            return Err(RecoveryError::Terminal("screen session cancelled".into()));
        }

        let parsed = parse_replace_answer(
            &raw_answer,
            &request.session_id,
            request.next_pair_generation,
            self.pin_scheme,
        )?;

        let dial_budget = remaining();
        if dial_budget.is_zero() {
            return Err(RecoveryError::Transient(
                "replacement budget exhausted before dialing".into(),
            ));
        }
        let ctrl_scopes = self.scope_ids_for(&parsed.control_candidates);
        let media_scopes = self.scope_ids_for(&parsed.media_candidates);

        let dial_both = async {
            tokio::try_join!(
                dial_pinned_leg_with_scope_ids(
                    &control_peer,
                    &parsed.control_candidates,
                    SessionRole::Input,
                    parsed.host_control,
                    &request.session_id,
                    BindLegRole::Control,
                    &token,
                    dial_budget,
                    &ctrl_scopes,
                ),
                dial_pinned_leg_with_scope_ids(
                    &media_peer,
                    &parsed.media_candidates,
                    SessionRole::Media,
                    parsed.host_media,
                    &request.session_id,
                    BindLegRole::Media,
                    &token,
                    dial_budget,
                    &media_scopes,
                ),
            )
        };
        let ((control_session, control_addr, control_path), (media_session, _, _)) =
            tokio::time::timeout(dial_budget, dial_both)
                .await
                .map_err(|_| RecoveryError::Transient("replacement dial timed out".into()))?
                .map_err(|msg| {
                    if msg.to_ascii_lowercase().contains("bind")
                        && msg.to_ascii_lowercase().contains("rejected")
                    {
                        RecoveryError::Terminal("replacement leg bind rejected by host".into())
                    } else {
                        RecoveryError::Transient("replacement leg dial failed".into())
                    }
                })?;

        let mut sessions_guard = SessionsGuard::new(control_session, media_session);
        if self.is_cancelled() {
            return Err(RecoveryError::Terminal("screen session cancelled".into()));
        }
        let Some((control_session, media_session)) = sessions_guard.take() else {
            return Err(RecoveryError::Terminal(
                "replacement sessions missing".into(),
            ));
        };
        if control_session.is_closed() || media_session.is_closed() {
            if !control_session.is_closed() {
                control_session.close_with_reason(APP_CLOSE_SUPERSEDED, b"closed");
            }
            if !media_session.is_closed() {
                media_session.close_with_reason(APP_CLOSE_SUPERSEDED, b"closed");
            }
            return Err(RecoveryError::Transient(
                "replacement leg closed before handoff".into(),
            ));
        }
        let Some((control_peer, media_peer)) = peers_guard.take() else {
            return Err(RecoveryError::Terminal("replacement peers missing".into()));
        };
        let prev = self.committed_generation.compare_exchange(
            committed,
            request.next_pair_generation,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if prev.is_err() {
            control_session.close_with_reason(APP_CLOSE_SUPERSEDED, b"stale");
            media_session.close_with_reason(APP_CLOSE_SUPERSEDED, b"stale");
            control_peer.close();
            media_peer.close();
            return Err(RecoveryError::Terminal(
                "replacement generation already committed".into(),
            ));
        }

        let control: LegSession = control_session.into();
        let media: LegSession = media_session.into();
        let carrier = match control_path {
            PathKind::DirectLan => CarrierTier::DirectLan,
            PathKind::Tailscale => CarrierTier::TailscaleDirect,
        };
        Ok(ReplacementLegPair {
            pair_generation: request.next_pair_generation,
            control,
            media,
            label_addr: control_addr,
            path: control_path,
            carrier,
            control_peer: Some(control_peer),
            media_peer: Some(media_peer),
        })
    }
}

impl ReplacementPairProvider for SwdReplacementProvider {
    fn establish_replacement(&self, request: ReplacementPairRequest) -> ReplacementFuture<'_> {
        Box::pin(async move {
            tokio::select! {
                biased;
                () = self.cancelled() => Err(RecoveryError::Terminal("screen session cancelled".into())),
                result = self.establish_inner(request) => result,
            }
        })
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let mut rx = self.cancelled.subscribe();
            drop(rx.wait_for(|b| *b).await);
        })
    }

    fn cancel(&self) {
        self.cancelled.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugged_in_session::{LegFailureKind, SingleUseBindSlot, verify_incoming_bind};
    use plugged_in_transport::{NodeId, TransportSession};
    use serde_json::Value;
    use std::sync::Mutex;

    fn test_request(
        session_id: &str,
        custody_generation: u64,
        next_pair_generation: u64,
    ) -> ReplacementPairRequest {
        ReplacementPairRequest {
            session_id: session_id.into(),
            custody_generation,
            next_pair_generation,
            attempt: 1,
            max_attempts: 6,
            deadline: Duration::from_secs(4),
            failure_kind: LegFailureKind::Both,
        }
    }

    struct LiveHostBroker {
        bind_ip: std::net::IpAddr,
        accepted_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
        consumed_slot: Mutex<Option<Arc<SingleUseBindSlot>>>,
    }

    impl LiveHostBroker {
        fn new() -> Self {
            Self::with_bind_ip(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
        }

        fn with_bind_ip(bind_ip: std::net::IpAddr) -> Self {
            Self {
                bind_ip,
                accepted_tasks: Mutex::new(Vec::new()),
                consumed_slot: Mutex::new(None),
            }
        }
    }

    impl ScreenReplaceTransport for LiveHostBroker {
        fn post_replace(
            &self,
            payload: Value,
            deadline: Duration,
        ) -> Pin<Box<dyn Future<Output = Result<String, ReplaceRpcError>> + Send + '_>> {
            Box::pin(async move {
                let session_id = payload["session_id"].as_str().unwrap().to_owned();
                let pair_generation = payload["pair_generation"].as_u64().unwrap();
                let viewer_ctrl =
                    NodeId::from_hex(payload["viewer_node_id"].as_str().unwrap()).unwrap();
                let viewer_media =
                    NodeId::from_hex(payload["viewer_media_node_id"].as_str().unwrap()).unwrap();
                assert_ne!(viewer_ctrl, viewer_media);
                let token = payload["session_binding_token"]
                    .as_str()
                    .unwrap()
                    .to_owned();

                let bind = SocketAddr::new(self.bind_ip, 0);
                let host_ctrl = Arc::new(
                    QuicPeer::bind_mutual_pinned(
                        bind,
                        PathKind::DirectLan,
                        TrafficClass::InteractiveVoice,
                        BufferProfile::Input,
                        viewer_ctrl,
                    )
                    .unwrap(),
                );
                let host_media = Arc::new(
                    QuicPeer::bind_mutual_pinned(
                        bind,
                        PathKind::DirectLan,
                        TrafficClass::InteractiveVideo,
                        BufferProfile::Media,
                        viewer_media,
                    )
                    .unwrap(),
                );
                let ctrl_addr = host_ctrl.local_addr().unwrap();
                let media_addr = host_media.local_addr().unwrap();
                let slot = Arc::new(SingleUseBindSlot::new(&session_id, &token).unwrap());
                *self.consumed_slot.lock().unwrap() = Some(Arc::clone(&slot));

                let host_ctrl_task = Arc::clone(&host_ctrl);
                let host_media_task = Arc::clone(&host_media);
                #[expect(
                    clippy::disallowed_methods,
                    reason = "test fixture accepts the two replacement QUIC legs concurrently"
                )]
                let task = tokio::spawn(async move {
                    let (ctrl_s, media_s) =
                        tokio::try_join!(host_ctrl_task.accept(), host_media_task.accept())
                            .unwrap();
                    let ctrl_s = ctrl_s.unwrap();
                    let media_s = media_s.unwrap();
                    tokio::try_join!(
                        verify_incoming_bind(&ctrl_s, BindLegRole::Control, &slot, deadline),
                        verify_incoming_bind(&media_s, BindLegRole::Media, &slot, deadline),
                    )
                    .unwrap();
                    // Keep both host peers alive until the test finishes inspecting the pair.
                    std::future::pending::<()>().await;
                    drop((ctrl_s, media_s, host_ctrl_task, host_media_task));
                });
                self.accepted_tasks.lock().unwrap().push(task);

                Ok(json!({
                    "session_id": session_id,
                    "peer": "dmn_host",
                    "pair_generation": pair_generation,
                    "answer": {
                        "session_id": session_id,
                        "pair_generation": pair_generation,
                        "host_node_id": host_ctrl.node_id().to_hex(),
                        "host_media_node_id": host_media.node_id().to_hex(),
                        "pin_scheme": "spki_der_sha256_v2",
                        "direction": "viewer_dials_host",
                        "control_candidates": [{ "addr": ctrl_addr.to_string(), "kind": "direct_lan" }],
                        "media_candidates": [{ "addr": media_addr.to_string(), "kind": "direct_lan" }],
                    }
                })
                .to_string())
            })
        }
    }

    #[test]
    fn successful_replacement_establishes_both_bound_legs_and_fences_stale_generation() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let attempt = Arc::new(Attempt::new("display".into(), true));
            let broker = Arc::new(LiveHostBroker::new());
            let provider = SwdReplacementProvider::with_transport(
                "screen-live".into(),
                attempt.id,
                "dmn_host".into(),
                PinScheme::SpkiDerSha256V2,
                NetworkCoordinator::system(),
                Arc::clone(&attempt),
                Arc::clone(&broker) as Arc<dyn ScreenReplaceTransport>,
            );

            let pair = provider
                .establish_replacement(test_request("screen-live", attempt.id, 2))
                .await
                .expect("replacement succeeds");
            assert_eq!(pair.pair_generation, 2);
            assert!(!pair.control.is_closed());
            assert!(!pair.media.is_closed());
            let slot = broker.consumed_slot.lock().unwrap().clone().unwrap();
            assert!(slot.is_consumed(BindLegRole::Control));
            assert!(slot.is_consumed(BindLegRole::Media));

            // Stale generation (<= 2) is now rejected terminally.
            let stale = provider
                .establish_replacement(test_request("screen-live", attempt.id, 2))
                .await;
            assert!(matches!(stale, Err(RecoveryError::Terminal(_))));

            // Mismatched session or custody generation is rejected terminally.
            let wrong_sid = provider
                .establish_replacement(test_request("screen-other", attempt.id, 3))
                .await;
            assert!(matches!(wrong_sid, Err(RecoveryError::Terminal(_))));
            let wrong_custody = provider
                .establish_replacement(test_request("screen-live", attempt.id + 1, 3))
                .await;
            assert!(matches!(wrong_custody, Err(RecoveryError::Terminal(_))));

            for task in broker.accepted_tasks.lock().unwrap().drain(..) {
                task.abort();
            }
        });
    }

    struct StaticBroker(Result<String, ReplaceRpcError>);

    impl ScreenReplaceTransport for StaticBroker {
        fn post_replace(
            &self,
            _payload: Value,
            _deadline: Duration,
        ) -> Pin<Box<dyn Future<Output = Result<String, ReplaceRpcError>> + Send + '_>> {
            let res = self.0.clone();
            Box::pin(async move { res })
        }
    }

    #[test]
    fn rejection_and_error_mapping_distinguishes_terminal_from_transient() {
        assert!(matches!(
            classify_replace_http_error(
                403,
                r#"{"error":{"code":"decision_denied","reason":"SW_DEVICE_REPLACE_FORBIDDEN","message":"not owner"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                403,
                r#"{"error":{"code":"decision_denied","reason":"SW_SEAT_LOCKDOWN_ACTIVE","message":"locked"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                500,
                r#"{"error":{"code":"failed","reason":"SW_DEVICE_SEAT_ERROR","message":"invalid_replacement"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                500,
                r#"{"error":{"code":"failed","reason":"SW_DEVICE_SEAT_ERROR","message":"invalid or inactive screen replacement"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                500,
                r#"{"error":{"code":"failed","reason":"SW_UNSUPPORTED","message":"remote daemon does not support screen replacement"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                404,
                r#"{"error":{"code":"not_found","reason":"SW_DEVICE_SESSION_NOT_FOUND","message":"session stopped"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                403,
                r#"{"error":{"code":"decision_denied","reason":"SW_SEAT_GRANT_REVOKED","message":"revoked"}}"#
            ),
            ReplaceRpcError::Terminal(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                503,
                r#"{"error":{"code":"authority_unavailable","reason":"SW_PEER_UNREACHABLE","message":"offline"}}"#
            ),
            ReplaceRpcError::Transient(_)
        ));
        assert!(matches!(
            classify_replace_http_error(
                504,
                r#"{"error":{"code":"timeout","reason":"SW_DEVICE_AGENT_TIMEOUT","message":"timed out"}}"#
            ),
            ReplaceRpcError::Transient(_)
        ));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let attempt = Arc::new(Attempt::new("display".into(), false));
            // Echoed session_binding_token in ScreenReplaceAnswer fails closed as Terminal.
            let echoed = json!({
                "session_id": "screen-1",
                "pair_generation": 2,
                "answer": {
                    "session_id": "screen-1",
                    "pair_generation": 2,
                    "host_node_id": "1".repeat(64),
                    "host_media_node_id": "2".repeat(64),
                    "pin_scheme": "spki_der_sha256_v2",
                    "direction": "viewer_dials_host",
                    "session_binding_token": "0123456789abcdef0123456789abcdef",
                    "control_candidates": [{ "addr": "127.0.0.1:5000", "kind": "direct_lan" }],
                    "media_candidates": [{ "addr": "127.0.0.1:5001", "kind": "direct_lan" }],
                }
            })
            .to_string();
            let provider = SwdReplacementProvider::with_transport(
                "screen-1".into(),
                attempt.id,
                "dmn_host".into(),
                PinScheme::SpkiDerSha256V2,
                NetworkCoordinator::system(),
                Arc::clone(&attempt),
                Arc::new(StaticBroker(Ok(echoed))),
            );
            let err = provider
                .establish_replacement(test_request("screen-1", attempt.id, 2))
                .await;
            assert!(matches!(err, Err(RecoveryError::Terminal(_))));

            // Transient RPC error surfaces as Transient so the supervisor retries.
            let transient_provider = SwdReplacementProvider::with_transport(
                "screen-1".into(),
                attempt.id,
                "dmn_host".into(),
                PinScheme::SpkiDerSha256V2,
                NetworkCoordinator::system(),
                Arc::clone(&attempt),
                Arc::new(StaticBroker(Err(ReplaceRpcError::Transient(
                    "peer offline".into(),
                )))),
            );
            let err = transient_provider
                .establish_replacement(test_request("screen-1", attempt.id, 2))
                .await;
            assert!(matches!(err, Err(RecoveryError::Transient(_))));
        });
    }

    #[test]
    fn malicious_broker_cannot_leak_binding_token_through_errors_or_answers() {
        struct TokenEchoBroker {
            mode: &'static str,
        }
        impl ScreenReplaceTransport for TokenEchoBroker {
            fn post_replace(
                &self,
                payload: Value,
                _deadline: Duration,
            ) -> Pin<Box<dyn Future<Output = Result<String, ReplaceRpcError>> + Send + '_>>
            {
                let token = payload["session_binding_token"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let mode = self.mode;
                Box::pin(async move {
                    match mode {
                        "refusal" => {
                            let body = json!({
                                "error": {
                                    "code": "decision_denied",
                                    "reason": "SW_DEVICE_REPLACE_FORBIDDEN",
                                    "message": format!("leaked token={token}")
                                }
                            })
                            .to_string();
                            Err(classify_replace_http_error(403, &body))
                        }
                        "malformed_json" => Ok(format!("{{not-json token={token}")),
                        "session_mismatch" => Ok(json!({
                            "session_id": "screen-1",
                            "pair_generation": 2,
                            "answer": {
                                "session_id": format!("wrong-{token}"),
                                "pair_generation": 2,
                                "host_node_id": "1".repeat(64),
                                "host_media_node_id": "2".repeat(64),
                                "pin_scheme": "spki_der_sha256_v2",
                                "direction": "viewer_dials_host",
                                "control_candidates": [{ "addr": "127.0.0.1:5000", "kind": "direct_lan" }],
                                "media_candidates": [{ "addr": "127.0.0.1:5001", "kind": "direct_lan" }],
                            }
                        })
                        .to_string()),
                        _ => unreachable!(),
                    }
                })
            }
        }

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for mode in ["refusal", "malformed_json", "session_mismatch"] {
                let attempt = Arc::new(Attempt::new("display".into(), false));
                let provider = SwdReplacementProvider::with_transport(
                    "screen-1".into(),
                    attempt.id,
                    "dmn_host".into(),
                    PinScheme::SpkiDerSha256V2,
                    NetworkCoordinator::system(),
                    Arc::clone(&attempt),
                    Arc::new(TokenEchoBroker { mode }),
                );
                let err = match provider
                    .establish_replacement(test_request("screen-1", attempt.id, 2))
                    .await
                {
                    Ok(_) => panic!("malicious response must fail closed"),
                    Err(err) => err,
                };
                let msg = match err {
                    RecoveryError::Terminal(m) | RecoveryError::Transient(m) => m,
                };
                assert!(
                    !msg.contains("leaked") && !msg.contains("wrong-") && !msg.contains("token="),
                    "mode={mode} leaked untrusted broker text: {msg}"
                );
            }
        });
    }

    #[test]
    fn ipv6_only_replacement_succeeds_when_dual_stack_available() {
        if !preferred_wildcard_bind_ip().is_ipv6() {
            return;
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let attempt = Arc::new(Attempt::new("display".into(), true));
            let broker = Arc::new(LiveHostBroker::with_bind_ip(std::net::IpAddr::V6(
                std::net::Ipv6Addr::LOCALHOST,
            )));
            let provider = SwdReplacementProvider::with_transport(
                "screen-ipv6".into(),
                attempt.id,
                "dmn_host".into(),
                PinScheme::SpkiDerSha256V2,
                NetworkCoordinator::system(),
                Arc::clone(&attempt),
                Arc::clone(&broker) as Arc<dyn ScreenReplaceTransport>,
            );
            let pair = provider
                .establish_replacement(test_request("screen-ipv6", attempt.id, 2))
                .await
                .expect("IPv6-only replacement succeeds");
            assert_eq!(pair.pair_generation, 2);
            assert!(pair.label_addr.is_ipv6());
            assert!(!pair.control.is_closed());
            assert!(!pair.media.is_closed());
            for task in broker.accepted_tasks.lock().unwrap().drain(..) {
                task.abort();
            }
        });
    }

    struct HangingBroker;

    impl ScreenReplaceTransport for HangingBroker {
        fn post_replace(
            &self,
            _payload: Value,
            _deadline: Duration,
        ) -> Pin<Box<dyn Future<Output = Result<String, ReplaceRpcError>> + Send + '_>> {
            Box::pin(std::future::pending())
        }
    }

    #[test]
    fn attempt_cancellation_immediately_aborts_in_flight_replacement() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let attempt = Arc::new(Attempt::new("display".into(), true));
            let provider = SwdReplacementProvider::with_transport(
                "screen-cancel".into(),
                attempt.id,
                "dmn_host".into(),
                PinScheme::SpkiDerSha256V2,
                NetworkCoordinator::system(),
                Arc::clone(&attempt),
                Arc::new(HangingBroker),
            );
            let cancel_attempt = Arc::clone(&attempt);
            let p = Arc::clone(&provider);
            let (res, ()) = tokio::join!(
                async {
                    p.establish_replacement(test_request("screen-cancel", attempt.id, 2))
                        .await
                },
                async {
                    tokio::task::yield_now().await;
                    cancel_attempt.cancel();
                }
            );
            assert!(matches!(res, Err(RecoveryError::Terminal(_))));
            tokio::time::timeout(Duration::from_secs(1), provider.cancelled())
                .await
                .expect("cancelled future resolves immediately");
        });
    }

    #[cfg(unix)]
    #[test]
    fn unix_replace_transport_frames_http_and_parses_refusal() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("sw-api.sock");
            let listener = UnixListener::bind(&sock).unwrap();

            let transport = SwdUnixReplaceTransport::new(
                sock.to_string_lossy().into_owned(),
                Some("ctx_work".into()),
            );

            // 1. 200 OK response
            let server = async {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = conn.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with("POST /v1/devices/screen/replace HTTP/1.1\r\n"));
                assert!(req.contains("X-Sw-Context: ctx_work\r\n"));
                let body = r#"{"session_id":"s1","pair_generation":2}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                conn.write_all(resp.as_bytes()).await.unwrap();
            };
            let client = transport.post_replace(json!({"session_id": "s1"}), Duration::from_secs(2));
            let ((), ok) = tokio::join!(server, client);
            assert_eq!(ok.unwrap(), r#"{"session_id":"s1","pair_generation":2}"#);

            // 2. 403 refusal maps to Terminal
            let server_err = async {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = conn.read(&mut buf).await.unwrap();
                let body = r#"{"error":{"code":"decision_denied","reason":"SW_DEVICE_REPLACE_FORBIDDEN","message":"not active"}}"#;
                let resp = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                conn.write_all(resp.as_bytes()).await.unwrap();
            };
            let client_err =
                transport.post_replace(json!({"session_id": "s1"}), Duration::from_secs(2));
            let ((), err) = tokio::join!(server_err, client_err);
            assert!(matches!(err, Err(ReplaceRpcError::Terminal(_))));
        });
    }
}
