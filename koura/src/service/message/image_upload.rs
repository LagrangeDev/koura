use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::{
    message::v2::CustomFacePbReserve1,
    service::v2::{
        ExtBizInfo, FileInfo, MsgInfo, Ntv2RichMediaResp, PicExtBizInfo, UploadResp,
    },
};
use prost::Message;

use crate::{
    common::{Bot, Protocol, entity::Scene},
    message::{Image, LocalImage, RichMediaExt},
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        packet::nt_v2_richmedia::{build_upload_request, gen_ext},
    },
};

#[oidb_command(0x11c5, 100)]
pub(crate) struct PrivateImageUploadReq {
    uin: i64,
    uid: String,
    file_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[oidb_command(0x11c4, 100)]
pub(crate) struct GroupImageUploadReq {
    group: i64,
    file_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[derive(Debug)]
pub(crate) struct ImageUploadResp {
    upload: UploadResp,
}

impl OidbServiceRequest for PrivateImageUploadReq {
    type Response = ImageUploadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request::<LocalImage>(
            Scene::Private(self.uin, self.uid),
            self.file_info,
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_image_upload_resp(data)
    }
}

impl OidbServiceRequest for GroupImageUploadReq {
    type Response = ImageUploadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request::<LocalImage>(
            Scene::Group(self.group),
            self.file_info,
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_image_upload_resp(data)
    }
}

fn decode_image_upload_resp(data: Bytes) -> anyhow::Result<ImageUploadResp> {
    let resp = Ntv2RichMediaResp::decode(data)?;
    let upload = resp
        .upload
        .ok_or_else(|| anyhow::anyhow!("empty upload response"))?;
    Ok(ImageUploadResp { upload })
}

pub(super) async fn upload_private_image(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    image: &LocalImage,
) -> anyhow::Result<ImageUploadResp> {
    let reserve = CustomFacePbReserve1 {
        sub_type: Some(image.sub_type as i32),
        summary: image.summary.clone(),
        ..Default::default()
    };
    let ext = ExtBizInfo {
        pic: Some(PicExtBizInfo {
            text_summary: image.summary.clone(),
            bytes_pb_reserve_c2c: Bytes::from_static(&[
                0x08, 0x00, 0x18, 0x00, 0x20, 0x00, 0x42, 0x00, 0x50, 0x00, 0x62, 0x00, 0x92,
                0x01, 0x00, 0x9A, 0x01, 0x00, 0xA2, 0x01, 0x0C, 0x08, 0x00, 0x12, 0x00, 0x18,
                0x00, 0x20, 0x00, 0x28, 0x00, 0x3A, 0x00,
            ])
            .into(),
            bytes_pb_reserve_troop: Some(reserve.encode_to_vec().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    ctx.send_request(PrivateImageUploadReq {
        uin,
        uid,
        file_info: image.build_file_info()?,
        ext_biz_info: ext,
    })
    .await
}

pub(super) async fn upload_group_image(
    ctx: &ServiceContext,
    group: i64,
    image: &LocalImage,
) -> anyhow::Result<ImageUploadResp> {
    let reserve = CustomFacePbReserve1 {
        sub_type: Some(image.sub_type as i32),
        summary: image.summary.clone(),
        ..Default::default()
    };
    let ext = ExtBizInfo {
        pic: Some(PicExtBizInfo {
            text_summary: image.summary.clone(),
            bytes_pb_reserve_c2c: Bytes::from_static(&[
                0x08, 0x00, 0x18, 0x00, 0x20, 0x00, 0x4A, 0x00, 0x50, 0x00, 0x62, 0x00, 0x92,
                0x01, 0x00, 0x9A, 0x01, 0x00, 0xAA, 0x01, 0x0C, 0x08, 0x00, 0x12, 0x00, 0x18,
                0x00, 0x20, 0x00, 0x28, 0x00, 0x3A, 0x00,
            ])
            .into(),
            bytes_pb_reserve_troop: Some(reserve.encode_to_vec().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    ctx.send_request(GroupImageUploadReq {
        group,
        file_info: image.build_file_info()?,
        ext_biz_info: ext,
    })
    .await
}

impl Bot {
    pub async fn upload_private_image(
        &self,
        uin: i64,
        mut image: LocalImage,
    ) -> anyhow::Result<Image> {
        let highway = self.require_highway()?;
        let uid = self.resolve_uid_required(uin)?.to_string();
        let upload_resp = upload_private_image(&self.service, uin, uid, &image).await?;
        let mut stream = image
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("stream empty"))?;

        if let Some(ext) = gen_ext(&upload_resp.upload, highway.block_size() as u32) {
            highway
                .upload(
                    &self.service,
                    1003,
                    &mut stream,
                    image.size,
                    image.md5,
                    Some(ext.encode_to_vec().into()),
                )
                .await?;
        }

        build_image(image, upload_resp.upload.msg_info.unwrap_or_default())
    }

    pub async fn upload_group_image(
        &self,
        group: i64,
        mut image: LocalImage,
    ) -> anyhow::Result<Image> {
        let highway = self.require_highway()?;
        let upload_resp = upload_group_image(&self.service, group, &image).await?;
        let mut stream = image
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("stream empty"))?;

        if let Some(ext) = gen_ext(&upload_resp.upload, highway.block_size() as u32) {
            highway
                .upload(
                    &self.service,
                    1004,
                    &mut stream,
                    image.size,
                    image.md5,
                    Some(ext.encode_to_vec().into()),
                )
                .await?;
        }

        build_image(image, upload_resp.upload.msg_info.unwrap_or_default())
    }
}

fn build_image(local_image: LocalImage, msg_info: MsgInfo) -> anyhow::Result<Image> {
    let index0 = msg_info
        .msg_info_body
        .first()
        .ok_or_else(|| anyhow::anyhow!("message info body empty"))?
        .index
        .as_ref();
    let image = Image {
        name: index0
            .and_then(|t| t.info.as_ref())
            .and_then(|t| t.file_name.clone())
            .unwrap_or_default(),
        file_uuid: index0.and_then(|t| t.file_uuid.clone()).unwrap_or_default(),
        sub_type: local_image.sub_type,
        summary: local_image.summary.unwrap_or_default(),
        md5: local_image.md5,
        sha1: local_image.sha1,
        width: local_image.width,
        height: local_image.height,
        opaque: Some(msg_info.encode_to_vec().into()),
    };
    Ok(image)
}
