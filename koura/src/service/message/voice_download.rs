use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::v2::{DownloadExt, IndexNode, Ntv2RichMediaResp};
use prost::Message;

use crate::{
    common::{Bot, Protocol, entity::Scene},
    message::{LocalVoice, Voice},
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        message::{
            MessageServiceExt,
            utils::{extract_index_node, parse_download_url},
        },
        packet::nt_v2_richmedia::build_download_request,
    },
};

#[oidb_command(0x126d, 200)]
pub(crate) struct PrivateVoiceDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

#[oidb_command(0x126e, 200)]
pub(crate) struct GroupVoiceDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

pub(crate) struct VoiceDownloadResp {
    url: String,
}

impl OidbServiceRequest for PrivateVoiceDownloadReq {
    type Response = VoiceDownloadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalVoice>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(VoiceDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

impl OidbServiceRequest for GroupVoiceDownloadReq {
    type Response = VoiceDownloadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalVoice>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(VoiceDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

pub(super) async fn get_private_voice_download_url(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    voice: &Voice,
) -> anyhow::Result<String> {
    let req = PrivateVoiceDownloadReq {
        node: extract_index_node(voice.opaque.as_deref(), 0)?,
        ext: None,
        scene: Scene::Private(uin, uid),
    };
    Ok(ctx.send_request(req).await?.url)
}

pub(super) async fn get_group_voice_download_url(
    ctx: &ServiceContext,
    group: i64,
    voice: &Voice,
) -> anyhow::Result<String> {
    let req = GroupVoiceDownloadReq {
        node: extract_index_node(voice.opaque.as_deref(), 0)?,
        ext: None,
        scene: Scene::Group(group),
    };
    Ok(ctx.send_request(req).await?.url)
}

impl Bot {
    /// 获取私聊语音下载链接
    pub async fn get_private_voice_download_url(
        &self,
        uin: i64,
        voice: &Voice,
    ) -> anyhow::Result<String> {
        self.service
            .get_private_voice_download_url(
                uin,
                self.friends().get_uid_required(uin)?.to_string(),
                voice,
            )
            .await
    }

    /// 获取群聊语音下载链接
    pub async fn get_group_voice_download_url(
        &self,
        group: i64,
        voice: &Voice,
    ) -> anyhow::Result<String> {
        self.service
            .get_group_voice_download_url(group, voice)
            .await
    }
}
