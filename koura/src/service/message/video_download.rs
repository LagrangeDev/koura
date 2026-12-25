use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::highway::v2::{DownloadExt, IndexNode, MsgInfo, Ntv2RichMediaResp};
use prost::Message;

use crate::{
    common::{ProtocolSet, entity::Scene},
    message::{LocalVideo, Video, primary_video_index},
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext, message::utils::parse_download_url,
        packet::nt_v2_richmedia::build_download_request,
    },
};

#[oidb_command(0x11e9, 200)]
pub(crate) struct PrivateVideoDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

#[oidb_command(0x11ea, 200)]
pub(crate) struct GroupVideoDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

pub(crate) struct VideoDownloadResp {
    url: String,
}

impl OidbServiceRequest for PrivateVideoDownloadReq {
    type Response = VideoDownloadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalVideo>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(VideoDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

impl OidbServiceRequest for GroupVideoDownloadReq {
    type Response = VideoDownloadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalVideo>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(VideoDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

fn extract_video_index_node(opaque: Option<&[u8]>) -> anyhow::Result<IndexNode> {
    let bytes = opaque.ok_or_else(|| anyhow::anyhow!("missing opaque msg_info payload"))?;
    let msg_info = MsgInfo::decode(bytes)?;
    primary_video_index(&msg_info)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("video msg_info missing index node"))
}

pub(super) async fn get_private_video_download_url(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    video: &Video,
) -> anyhow::Result<String> {
    let req = PrivateVideoDownloadReq {
        node: extract_video_index_node(video.opaque.as_deref())?,
        ext: None,
        scene: Scene::Private(uin, uid),
    };
    Ok(ctx.send_request(req).await?.url)
}

pub(super) async fn get_group_video_download_url(
    ctx: &ServiceContext,
    group: i64,
    video: &Video,
) -> anyhow::Result<String> {
    let req = GroupVideoDownloadReq {
        node: extract_video_index_node(video.opaque.as_deref())?,
        ext: None,
        scene: Scene::Group(group),
    };
    Ok(ctx.send_request(req).await?.url)
}
