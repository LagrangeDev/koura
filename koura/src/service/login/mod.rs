mod info_sync;
mod trans_emp;
mod wtlogin;

use std::{future::Future, sync::Arc};

use bytes::Bytes;
pub(crate) use info_sync::RegisterError;
pub use trans_emp::{QrCode, QrcodeState};

use crate::{common::Session, service::ServiceContext};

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
