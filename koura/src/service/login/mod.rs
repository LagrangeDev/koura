mod info_sync;
mod trans_emp;
mod wtlogin;

use std::{future::Future, sync::Arc};

use bytes::Bytes;
pub(crate) use info_sync::{RegisterError, try_online};
pub use trans_emp::{QrCode, QrcodeState};

use crate::{
    common::{Bot, Session},
    service::ServiceContext,
};

pub(crate) fn require_session(ctx: &ServiceContext) -> anyhow::Result<&Arc<Session>> {
    ctx.extensions()
        .get::<Arc<Session>>()
        .ok_or_else(|| anyhow::anyhow!("session not registered in extensions"))
}

pub trait LoginServiceExt {
    fn fetch_qrcode(&self, qrcode_size: u32) -> impl Future<Output = anyhow::Result<QrCode>> + Send;
    fn get_qrcode_result(
        &self,
        qr_sig: Bytes,
    ) -> impl Future<Output = anyhow::Result<QrcodeState>> + Send;
}

impl LoginServiceExt for ServiceContext {
    async fn fetch_qrcode(&self, qrcode_size: u32) -> anyhow::Result<QrCode> {
        trans_emp::fetch_qrcode(self, qrcode_size).await
    }

    async fn get_qrcode_result(&self, qr_sig: Bytes) -> anyhow::Result<QrcodeState> {
        trans_emp::get_qrcode_result(self, qr_sig).await
    }
}

/// High-level login & online operations on [`Bot`].
pub trait LoginBotExt {
    fn fetch_qrcode(&self, qrcode_size: u32) -> impl Future<Output = anyhow::Result<QrCode>> + Send;
    fn get_qrcode_result(
        &self,
        qr_sig: Bytes,
    ) -> impl Future<Output = anyhow::Result<QrcodeState>> + Send;
    fn qrcode_login(&self) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn online(&self) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl LoginBotExt for Bot {
    async fn fetch_qrcode(&self, qrcode_size: u32) -> anyhow::Result<QrCode> {
        self.service().fetch_qrcode(qrcode_size).await
    }

    async fn get_qrcode_result(&self, qr_sig: Bytes) -> anyhow::Result<QrcodeState> {
        self.service().get_qrcode_result(qr_sig).await
    }

    async fn qrcode_login(&self) -> anyhow::Result<()> {
        wtlogin::bot_qrcode_login(self).await
    }

    async fn online(&self) -> anyhow::Result<()> {
        info_sync::bot_online(self).await
    }
}
