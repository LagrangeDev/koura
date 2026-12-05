use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::v2::{DownloadExt, IndexNode, Ntv2RichMediaResp};
use prost::Message;

use crate::{
    common::{Bot, Protocol, entity::Scene},
    message::{Image, LocalImage},
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        message::{
            MessageServiceExt,
            utils::{extract_index_node, parse_download_url},
        },
        packet::nt_v2_richmedia::build_download_request,
    },
};

#[oidb_command(0x11c5, 200)]
pub(crate) struct PrivateImageDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

#[oidb_command(0x11c4, 200)]
pub(crate) struct GroupImageDownloadReq {
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
}

pub(crate) struct ImageDownloadResp {
    url: String,
}

impl OidbServiceRequest for PrivateImageDownloadReq {
    type Response = ImageDownloadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalImage>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(ImageDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

impl OidbServiceRequest for GroupImageDownloadReq {
    type Response = ImageDownloadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(
            build_download_request::<LocalImage>(self.node, self.ext, self.scene)?
                .encode_to_vec()
                .into(),
        )
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        let resp = Ntv2RichMediaResp::decode(data)?;
        Ok(ImageDownloadResp {
            url: parse_download_url(resp)?,
        })
    }
}

pub(super) async fn get_private_image_download_url(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    image: &Image,
) -> anyhow::Result<String> {
    let req = PrivateImageDownloadReq {
        node: extract_index_node(image.opaque.as_deref(), 0)?,
        ext: None,
        scene: Scene::Private(uin, uid),
    };
    Ok(ctx.send_request(req).await?.url)
}

pub(super) async fn get_group_image_download_url(
    ctx: &ServiceContext,
    group: i64,
    image: &Image,
) -> anyhow::Result<String> {
    let req = GroupImageDownloadReq {
        node: extract_index_node(image.opaque.as_deref(), 0)?,
        ext: None,
        scene: Scene::Group(group),
    };
    Ok(ctx.send_request(req).await?.url)
}

impl Bot {
    /// 获取私聊图片下载链接
    pub async fn get_private_image_download_url(
        &self,
        uin: i64,
        image: &Image,
    ) -> anyhow::Result<String> {
        self.service
            .get_private_image_download_url(
                uin,
                self.friends().get_uid_required(uin)?.to_string(),
                image,
            )
            .await
    }

    /// 获取群聊图片下载链接
    pub async fn get_group_image_download_url(
        &self,
        group: i64,
        image: &Image,
    ) -> anyhow::Result<String> {
        self.service
            .get_group_image_download_url(group, image)
            .await
    }
}
