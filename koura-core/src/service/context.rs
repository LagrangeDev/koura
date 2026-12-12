use std::{sync::Arc, time::Duration};

use arc_swap::ArcSwap;
use koura_types::{AppInfo, DeviceInfo};
use tokio::time;

use crate::{
    ConnState, Extensions, PacketError, Sign, SignContext, SsoAuth,
    packet::PacketContext,
    service::{
        PacketEnv, ServiceAction, ServiceRequest, SsoError, SsoPacket, UnsupportedProtocolError,
    },
};

#[derive(Debug)]
pub struct ServiceContext {
    app_info: Arc<AppInfo>,
    device_info: Arc<DeviceInfo>,
    sso_auth: Arc<ArcSwap<SsoAuth>>,
    extensions: Arc<Extensions>,
    sign: Box<dyn Sign>,
    sign_timeout: Duration,
    pub(crate) packet: PacketContext,
}

impl ServiceContext {
    pub(crate) fn new(
        app_info: Arc<AppInfo>,
        device_info: Arc<DeviceInfo>,
        sso_auth: Arc<ArcSwap<SsoAuth>>,
        extensions: Arc<Extensions>,
        sign: Box<dyn Sign>,
        sign_timeout: Duration,
        packet: PacketContext,
    ) -> Self {
        Self {
            app_info,
            device_info,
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

    pub fn device_info(&self) -> &DeviceInfo {
        &self.device_info
    }

    pub fn sso_auth(&self) -> Arc<SsoAuth> {
        self.sso_auth.load_full()
    }

    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    pub fn conn_state(&self) -> ConnState {
        self.packet.state()
    }

    pub fn force_reconnect(&self, reason: &'static str) {
        self.packet.force_reconnect(reason);
    }

    pub fn trigger_shutdown(&self) {
        self.packet.trigger_shutdown();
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
            device_info: &self.device_info,
            auth: &auth,
            extensions: &self.extensions,
        };
        let data = req.encode(&env)?;
        let seq = self.new_sequence();

        let sign_ctx = SignContext {
            command: S::COMMAND,
            seq,
            body: &data,
            app_info: &self.app_info,
            device_info: &self.device_info,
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
            device_info: &self.device_info,
            auth: &resp_auth,
            extensions: &self.extensions,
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

