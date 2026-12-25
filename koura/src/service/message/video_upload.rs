use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::highway::v2::{
    ExtBizInfo, FileInfo, MsgInfo, Ntv2RichMediaResp, PicExtBizInfo, PttExtBizInfo, UploadResp,
    VideoExtBizInfo,
};
use prost::Message;

use crate::{
    common::{Bot, ProtocolSet, entity::Scene},
    message::{LocalVideo, RichMediaExt, Video, primary_video_index},
    plugin::highway::require_bot_highway,
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        packet::nt_v2_richmedia::{
            build_upload_request_with_sub_files, gen_ext_with_hashes, gen_sub_ext,
        },
    },
};

const THUMBNAIL_SUB_FILE_TYPE: u32 = 100;
const PRIVATE_VIDEO_HIGHWAY_CMD: u32 = 1001;
const PRIVATE_VIDEO_THUMB_HIGHWAY_CMD: u32 = 1002;
const GROUP_VIDEO_HIGHWAY_CMD: u32 = 1005;
const GROUP_VIDEO_THUMB_HIGHWAY_CMD: u32 = 1006;

#[oidb_command(0x11e9, 100)]
pub(crate) struct PrivateVideoUploadReq {
    uin: i64,
    uid: String,
    file_info: FileInfo,
    thumbnail_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[oidb_command(0x11ea, 100)]
pub(crate) struct GroupVideoUploadReq {
    group: i64,
    file_info: FileInfo,
    thumbnail_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[derive(Debug)]
pub(crate) struct VideoUploadResp {
    upload: UploadResp,
}

impl OidbServiceRequest for PrivateVideoUploadReq {
    type Response = VideoUploadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request_with_sub_files::<LocalVideo>(
            Scene::Private(self.uin, self.uid),
            self.file_info,
            vec![(THUMBNAIL_SUB_FILE_TYPE, self.thumbnail_info)],
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_video_upload_resp(data)
    }
}

impl OidbServiceRequest for GroupVideoUploadReq {
    type Response = VideoUploadResp;
    const SUPPORT_PROTOCOLS: ProtocolSet = ProtocolSet::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request_with_sub_files::<LocalVideo>(
            Scene::Group(self.group),
            self.file_info,
            vec![(THUMBNAIL_SUB_FILE_TYPE, self.thumbnail_info)],
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_video_upload_resp(data)
    }
}

fn decode_video_upload_resp(data: Bytes) -> anyhow::Result<VideoUploadResp> {
    let resp = Ntv2RichMediaResp::decode(data)?;
    let upload = resp
        .upload
        .ok_or_else(|| anyhow::anyhow!("empty upload response"))?;
    Ok(VideoUploadResp { upload })
}

fn video_ext_biz_info() -> ExtBizInfo {
    ExtBizInfo {
        pic: Some(PicExtBizInfo {
            biz_type: Some(0),
            text_summary: Some(String::new()),
            ..Default::default()
        }),
        video: Some(VideoExtBizInfo {
            bytes_pb_reserve: Some(Bytes::from_static(&[0x80, 0x01, 0x00])),
            ..Default::default()
        }),
        ptt: Some(PttExtBizInfo {
            bytes_reserve: Some(Bytes::new()),
            bytes_pb_reserve: Some(Bytes::new()),
            bytes_general_flags: Some(Bytes::new()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(super) async fn upload_private_video(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    video: &LocalVideo,
) -> anyhow::Result<VideoUploadResp> {
    ctx.send_request(PrivateVideoUploadReq {
        uin,
        uid,
        file_info: video.build_file_info()?,
        thumbnail_info: video.build_thumbnail_file_info()?,
        ext_biz_info: video_ext_biz_info(),
    })
    .await
}

pub(super) async fn upload_group_video(
    ctx: &ServiceContext,
    group: i64,
    video: &LocalVideo,
) -> anyhow::Result<VideoUploadResp> {
    ctx.send_request(GroupVideoUploadReq {
        group,
        file_info: video.build_file_info()?,
        thumbnail_info: video.build_thumbnail_file_info()?,
        ext_biz_info: video_ext_biz_info(),
    })
    .await
}

async fn upload_video_media(
    bot: &Bot,
    mut video: LocalVideo,
    upload: UploadResp,
    video_cmd: u32,
    thumb_cmd: u32,
) -> anyhow::Result<Video> {
    let highway = require_bot_highway(bot)?;
    let block_size = highway.block_size() as u32;

    if let Some(ext) = gen_ext_with_hashes(&upload, block_size, video.highway_sha1_hashes()) {
        let mut stream = video
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("stream empty"))?;
        highway
            .upload(
                bot.service(),
                video_cmd,
                &mut stream,
                video.size,
                video.md5,
                Some(ext.encode_to_vec().into()),
            )
            .await?;
    }

    let thumb_sub = upload
        .sub_file_infos
        .iter()
        .find(|info| info.sub_type == Some(THUMBNAIL_SUB_FILE_TYPE))
        .or_else(|| upload.sub_file_infos.first());

    if let Some(sub_file_info) = thumb_sub
        && let Some(sub_ext) = gen_sub_ext(
            &upload,
            sub_file_info,
            block_size,
            vec![Bytes::copy_from_slice(&video.thumbnail.sha1)],
        )
    {
        let mut thumb_stream = video
            .thumbnail
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("thumbnail stream empty"))?;
        highway
            .upload(
                bot.service(),
                thumb_cmd,
                &mut thumb_stream,
                video.thumbnail.size,
                video.thumbnail.md5,
                Some(sub_ext.encode_to_vec().into()),
            )
            .await?;
    }

    build_video(video, upload.msg_info.unwrap_or_default())
}

pub(super) async fn bot_upload_private_video(
    bot: &Bot,
    uin: i64,
    video: LocalVideo,
) -> anyhow::Result<Video> {
    let uid = bot.resolve_uid_required(uin)?.to_string();
    let upload_resp = upload_private_video(bot.service(), uin, uid, &video).await?;
    upload_video_media(
        bot,
        video,
        upload_resp.upload,
        PRIVATE_VIDEO_HIGHWAY_CMD,
        PRIVATE_VIDEO_THUMB_HIGHWAY_CMD,
    )
    .await
}

pub(super) async fn bot_upload_group_video(
    bot: &Bot,
    group: i64,
    video: LocalVideo,
) -> anyhow::Result<Video> {
    let upload_resp = upload_group_video(bot.service(), group, &video).await?;
    upload_video_media(
        bot,
        video,
        upload_resp.upload,
        GROUP_VIDEO_HIGHWAY_CMD,
        GROUP_VIDEO_THUMB_HIGHWAY_CMD,
    )
    .await
}

fn build_video(local_video: LocalVideo, msg_info: MsgInfo) -> anyhow::Result<Video> {
    let index0 =
        primary_video_index(&msg_info).ok_or_else(|| anyhow::anyhow!("message info body empty"))?;
    let duration = local_video.duration_secs();
    Ok(Video {
        name: index0
            .info
            .as_ref()
            .and_then(|t| t.file_name.clone())
            .unwrap_or_default(),
        file_uuid: index0.file_uuid.clone().unwrap_or_default(),
        md5: local_video.md5,
        sha1: local_video.sha1,
        width: local_video.width,
        height: local_video.height,
        duration,
        opaque: Some(msg_info.encode_to_vec().into()),
    })
}
