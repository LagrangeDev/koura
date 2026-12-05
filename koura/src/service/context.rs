use std::{sync::Arc, time::Duration};

use arc_swap::ArcSwap;
use tokio::time;

use crate::{
    common::{AppInfo, Extensions, PacketContext, PacketError, Sign, SignContext, SsoAuth},
    service::{
        PacketEnv, ServiceAction, ServiceRequest, SsoError, UnsupportedProtocolError,
        packet::sso_packet::SsoPacket,
    },
};

#[derive(Debug)]
pub struct ServiceContext {
    app_info: Arc<AppInfo>,
    sso_auth: Arc<ArcSwap<SsoAuth>>,
    extensions: Arc<Extensions>,
    sign: Box<dyn Sign>,
    sign_timeout: Duration,
    pub(crate) packet: PacketContext,
}

impl ServiceContext {
    pub(crate) fn new(
        app_info: Arc<AppInfo>,
        sso_auth: Arc<ArcSwap<SsoAuth>>,
        extensions: Arc<Extensions>,
        sign: Box<dyn Sign>,
        sign_timeout: Duration,
        packet: PacketContext,
    ) -> Self {
        Self {
            app_info,
            sso_auth,
            extensions,
            sign,
            sign_timeout,
            packet,
        }
    }

    pub fn app_info(&self) -> &AppInfo {
        &self.app_info
    }

    pub fn sso_auth(&self) -> Arc<SsoAuth> {
        self.sso_auth.load_full()
    }

    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    fn new_sequence(&self) -> i32 {
        self.packet.next_sequence()
    }

    pub async fn send_request<S>(&self, req: S) -> anyhow::Result<S::Response>
    where
        S: ServiceRequest,
    {
        if self.app_info.protocol.is_empty()
            || !S::METADATA.support_protocols.contains(self.app_info.protocol)
        {
            return Err(UnsupportedProtocolError {
                command: S::COMMAND,
                current: self.app_info.protocol,
                supported: S::METADATA.support_protocols,
            }
            .into());
        }

        if self.packet.is_closed() {
            return Err(PacketError::Closed.into());
        }

        let auth = self.sso_auth.load_full();
        let env = PacketEnv {
            app_info: &self.app_info,
            auth: &auth,
        };
        let data = req.encode(&env)?;
        let seq = self.new_sequence();

        let sign_ctx = SignContext {
            command: S::COMMAND,
            seq,
            body: &data,
            app_info: &self.app_info,
            auth: &auth,
            extensions: &self.extensions,
            service: self,
        };
        let secure_info = time::timeout(self.sign_timeout, self.sign.get_sec_sign(&sign_ctx))
            .await
            .map_err(|_| PacketError::SignTimeout)?
            .map_err(PacketError::Sign)?;

        let sso_packet = SsoPacket {
            command: S::COMMAND.to_string(),
            data,
            sequence: seq,
            ..Default::default()
        };

        let resp_sso_packet = self
            .packet
            .send_sso_request(sso_packet, &S::METADATA, secure_info)
            .await?;

        if resp_sso_packet.ret_code != 0 {
            return Err(SsoError {
                command: resp_sso_packet.command,
                ret_code: resp_sso_packet.ret_code,
                extra: resp_sso_packet.extra,
            }
            .into());
        }

        let resp_auth = self.sso_auth.load_full();
        let resp_env = PacketEnv {
            app_info: &self.app_info,
            auth: &resp_auth,
        };
        S::decode(resp_sso_packet.data, &resp_env)
    }

    pub async fn run<A>(&self, action: A) -> anyhow::Result<A::Output>
    where
        A: ServiceAction,
    {
        action.execute(self).await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use async_trait::async_trait;
    use bytes::Bytes;
    use futures_util::{SinkExt, StreamExt};
    use koura_macros::command;
    use koura_proto::common::v2::SsoSecureInfo;
    use tokio::{net::TcpListener, sync::mpsc, time};
    use tokio_util::codec::Framed;

    use crate::{
        common::{
            App, Bot, PacketError, Protocol, Sign, SignContext,
            network::{LengthCodec, Packet},
            packet::test_support::{
                NoopSign, decode_client_sso_frame, encode_server_sso_frame,
                encode_server_sso_frame_with_status, test_app_info, test_config,
                test_session_with_sigs,
            },
        },
        event::SessionExpired,
        service::{
            EncryptType, Metadata, PacketEnv, RequestType, ServiceAction, ServiceContext,
            ServiceRequest, SsoError, UnsupportedProtocolError,
        },
    };

    #[command("Test.Echo")]
    struct EchoReq(Bytes);

    impl ServiceRequest for EchoReq {
        type Response = Bytes;
        const METADATA: Metadata = Metadata {
            encrypt_type: EncryptType::None,
            request_type: RequestType::Simple,
            support_protocols: Protocol::all(),
        };

        fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
            Ok(self.0)
        }

        fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
            Ok(data)
        }
    }

    #[command("Test.AndroidOnly")]
    struct AndroidOnlyReq;

    impl ServiceRequest for AndroidOnlyReq {
        type Response = ();
        const METADATA: Metadata = Metadata {
            encrypt_type: EncryptType::None,
            request_type: RequestType::Simple,
            support_protocols: Protocol::ANDROID,
        };

        fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
            Ok(Bytes::new())
        }

        fn decode(_data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
            Ok(())
        }
    }

    #[command("Test.FetchSignToken")]
    struct FetchSignTokenReq;

    impl ServiceRequest for FetchSignTokenReq {
        type Response = Bytes;
        const METADATA: Metadata = Metadata {
            encrypt_type: EncryptType::None,
            request_type: RequestType::Simple,
            support_protocols: Protocol::all(),
        };

        fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
            Ok(Bytes::from_static(b"need_token"))
        }

        fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
            Ok(data)
        }
    }

    struct EchoTwiceAction(Bytes);

    #[async_trait]
    impl ServiceAction for EchoTwiceAction {
        type Output = (Bytes, Bytes);

        async fn execute(self, ctx: &ServiceContext) -> anyhow::Result<Self::Output> {
            let a = ctx.send_request(EchoReq(self.0.clone())).await?;
            let b = ctx.send_request(EchoReq(self.0)).await?;
            Ok((a, b))
        }
    }

    #[tokio::test]
    async fn rejects_unsupported_protocol_before_sending() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut framed = Framed::new(socket, LengthCodec);
            // Must not receive any packet before the client shuts down.
            assert!(
                framed.next().await.is_none(),
                "server should not receive unsupported request"
            );
        });

        let bot = Bot::builder(test_app_info()) // Protocol::MACOS
            .session(test_session_with_sigs())
            .sign_provider(Box::new(NoopSign))
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        let err = bot
            .service()
            .send_request(AndroidOnlyReq)
            .await
            .unwrap_err();
        let proto_err = err
            .downcast_ref::<UnsupportedProtocolError>()
            .expect("expected UnsupportedProtocolError");
        assert_eq!(proto_err.command, "Test.AndroidOnly");
        assert_eq!(proto_err.current, Protocol::MACOS);
        assert_eq!(proto_err.supported, Protocol::ANDROID);

        bot.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn request_nonzero_ret_code_returns_sso_error_while_downlink_push_still_dispatches() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut framed = Framed::new(socket, LengthCodec);

            // 1. Reply to Test.Echo with non-zero ret_code -> should become SsoError.
            let p = framed.next().await.unwrap().unwrap();
            let (seq, cmd, _) = decode_client_sso_frame(p.0, &[0; 16]).unwrap();
            assert_eq!(cmd, "Test.Echo");
            framed
                .send(Packet(encode_server_sso_frame_with_status(
                    seq,
                    -10008,
                    "bad request",
                    &cmd,
                    b"",
                )))
                .await
                .unwrap();

            // 2. Push downlink EmptyEvent with ret_code == -10001 -> must still emit SessionExpired.
            framed
                .send(Packet(encode_server_sso_frame_with_status(
                    0,
                    -10001,
                    "session expired push",
                    "",
                    b"",
                )))
                .await
                .unwrap();

            let _ = framed.next().await;
        });

        let (expired_tx, mut expired_rx) = mpsc::unbounded_channel();
        let app = App::new().on_session_expired(move |_, ev: SessionExpired| {
            let tx = expired_tx.clone();
            async move {
                let _ = tx.send(ev.msg);
                Ok::<(), anyhow::Error>(())
            }
        });

        let bot = Bot::builder(test_app_info())
            .session(test_session_with_sigs())
            .sign_provider(Box::new(NoopSign))
            .app(app)
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        let err = bot
            .service()
            .send_request(EchoReq(Bytes::from_static(b"hi")))
            .await
            .unwrap_err();
        let sso_err = err
            .downcast_ref::<SsoError>()
            .expect("expected SsoError on non-zero ret_code");
        assert_eq!(sso_err.command, "Test.Echo");
        assert_eq!(sso_err.ret_code, -10008);
        assert_eq!(sso_err.extra, "bad request");

        let expired_msg = time::timeout(Duration::from_secs(1), expired_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(expired_msg, "session expired push");

        bot.shutdown().await;
        server.await.unwrap();
    }

    #[derive(Debug)]
    struct LazyTokenSign {
        token_fetches: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Sign for LazyTokenSign {
        async fn get_sec_sign(
            &self,
            ctx: &SignContext<'_>,
        ) -> anyhow::Result<Option<SsoSecureInfo>> {
            if ctx.command == "Test.FetchSignToken" {
                return Ok(None);
            }
            let expected_tag = ctx
                .extensions
                .get::<String>()
                .ok_or_else(|| anyhow::anyhow!("missing extension tag"))?;
            assert_eq!(expected_tag, "custom_ext_value");
            assert_eq!(ctx.auth.uin, 123456789);

            self.token_fetches.fetch_add(1, Ordering::SeqCst);
            let token = ctx.service.send_request(FetchSignTokenReq).await?;
            Ok(Some(SsoSecureInfo {
                sec_sign: Some(token),
                sec_token: Some(Bytes::from_static(b"tok")),
                sec_extra: Some(Bytes::from_static(b"ext")),
            }))
        }
    }

    #[tokio::test]
    async fn sign_context_accesses_extensions_and_lazily_calls_service_and_runs_action() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut framed = Framed::new(socket, LengthCodec);
            while let Some(Ok(p)) = framed.next().await {
                let (seq, cmd, body) = decode_client_sso_frame(p.0, &[0; 16]).unwrap();
                let reply = if cmd == "Test.FetchSignToken" {
                    Bytes::from_static(b"lazy_sig_bytes")
                } else {
                    body
                };
                framed
                    .send(Packet(encode_server_sso_frame(seq, &cmd, &reply)))
                    .await
                    .unwrap();
            }
        });

        let fetches = Arc::new(AtomicUsize::new(0));
        let bot = Bot::builder(test_app_info())
            .session(test_session_with_sigs())
            .extension("custom_ext_value".to_string())
            .sign_provider(Box::new(LazyTokenSign {
                token_fetches: fetches.clone(),
            }))
            .network_config(test_config(addr))
            .run()
            .await
            .unwrap();

        let (a, b) = bot
            .service()
            .run(EchoTwiceAction(Bytes::from_static(b"ping")))
            .await
            .unwrap();
        assert_eq!(a, Bytes::from_static(b"ping"));
        assert_eq!(b, Bytes::from_static(b"ping"));
        assert_eq!(fetches.load(Ordering::SeqCst), 2);

        bot.shutdown().await;
        server.await.unwrap();
    }

    #[derive(Debug)]
    struct SlowSign;

    #[async_trait]
    impl Sign for SlowSign {
        async fn get_sec_sign(
            &self,
            _ctx: &SignContext<'_>,
        ) -> anyhow::Result<Option<SsoSecureInfo>> {
            time::sleep(Duration::from_secs(5)).await;
            Ok(None)
        }
    }

    #[tokio::test]
    async fn sign_timeout_returns_packet_error_sign_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            time::sleep(Duration::from_millis(200)).await;
        });

        let mut cfg = test_config(addr);
        cfg.sign_timeout = Duration::from_millis(40);
        let bot = Bot::builder(test_app_info())
            .session(test_session_with_sigs())
            .sign_provider(Box::new(SlowSign))
            .network_config(cfg)
            .run()
            .await
            .unwrap();

        let err = bot
            .service()
            .send_request(EchoReq(Bytes::from_static(b"slow")))
            .await
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<PacketError>(),
            Some(PacketError::SignTimeout)
        ));

        bot.shutdown().await;
        server.await.unwrap();
    }
}
