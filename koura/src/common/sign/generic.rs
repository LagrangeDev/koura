use ahash::AHashSet;
use anyhow::Context;
use async_trait::async_trait;
use koura_core::sign::DEFAULT_PC_CMD_LIST;
use koura_proto::common::v2::SsoSecureInfo;
use serde::{Deserialize, Serialize};

use super::{Sign, SignContext};

#[derive(Debug)]
pub struct GenericSign {
    base_url: String,
    token: String,
    client: reqwest::Client,
    list: AHashSet<&'static str>,
}

impl GenericSign {
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            base_url: url.into(),
            token: token.into(),
            client: reqwest::Client::default(),
            list: AHashSet::from_iter(DEFAULT_PC_CMD_LIST),
        }
    }
}

#[async_trait]
impl Sign for GenericSign {
    async fn get_sec_sign(&self, ctx: &SignContext<'_>) -> anyhow::Result<Option<SsoSecureInfo>> {
        if !self.list.contains(ctx.command) {
            return Ok(None);
        };
        let payload = SignReq {
            command: ctx.command.to_owned(),
            seq: ctx.seq,
            uin: ctx.auth.uin,
            guid: hex::encode(ctx.device_info.guid),
            body: hex::encode_upper(ctx.body),
            qua: ctx.app_info.qua.clone(),
        };
        let resp: SignResp = self
            .client
            .post(self.base_url.as_str())
            .bearer_auth(&self.token)
            .json(&payload)
            .send()
            .await
            .context("sign request failed")?
            .error_for_status()?
            .json()
            .await
            .context("deserialize sign failed")?;

        if resp.code != 0 {
            return Err(anyhow::anyhow!("sign request failed: {}", resp.message));
        }
        let resp = resp.value;

        Ok(Some(SsoSecureInfo {
            sec_sign: Some(hex::decode(resp.sec_sign.as_str())?.into()),
            sec_token: Some(hex::decode(resp.sec_token.as_str())?.into()),
            sec_extra: Some(hex::decode(resp.sec_extra.as_str())?.into()),
        }))
    }
}

#[derive(Serialize)]
struct SignReq {
    command: String,
    seq: i32,
    body: String,
    uin: i64,
    guid: String,
    qua: String,
}

#[derive(Deserialize)]
struct SignResp {
    code: i32,
    message: String,
    value: SignData,
}

#[derive(Deserialize)]
struct SignData {
    sec_sign: String,
    sec_token: String,
    sec_extra: String,
}
