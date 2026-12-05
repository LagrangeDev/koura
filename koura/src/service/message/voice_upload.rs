use bytes::Bytes;
use koura_macros::oidb_command;
use koura_proto::service::v2::{
    ExtBizInfo, FileInfo, MsgInfo, Ntv2RichMediaResp, PicExtBizInfo, PttExtBizInfo, UploadResp,
};
use prost::Message;

use crate::{
    common::{Bot, Protocol, entity::Scene},
    message::{LocalVoice, RichMediaExt, Voice},
    service::{
        OidbServiceRequest, PacketEnv, ServiceContext,
        packet::nt_v2_richmedia::{build_upload_request, gen_ext},
    },
};

#[oidb_command(0x126d, 100)]
pub(crate) struct PrivateVoiceUploadReq {
    uin: i64,
    uid: String,
    file_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[oidb_command(0x126e, 100)]
pub(crate) struct GroupVoiceUploadReq {
    group: i64,
    file_info: FileInfo,
    ext_biz_info: ExtBizInfo,
}

#[derive(Debug)]
pub(crate) struct VoiceUploadResp {
    upload: UploadResp,
}

impl OidbServiceRequest for PrivateVoiceUploadReq {
    type Response = VoiceUploadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request::<LocalVoice>(
            Scene::Private(self.uin, self.uid),
            self.file_info,
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_voice_upload_resp(data)
    }
}

impl OidbServiceRequest for GroupVoiceUploadReq {
    type Response = VoiceUploadResp;
    const SUPPORT_PROTOCOLS: Protocol = Protocol::all();

    fn encode(self, _env: &PacketEnv<'_>) -> anyhow::Result<Bytes> {
        Ok(build_upload_request::<LocalVoice>(
            Scene::Group(self.group),
            self.file_info,
            self.ext_biz_info,
        )?
        .encode_to_vec()
        .into())
    }

    fn decode(data: Bytes, _env: &PacketEnv<'_>) -> anyhow::Result<Self::Response> {
        decode_voice_upload_resp(data)
    }
}

fn decode_voice_upload_resp(data: Bytes) -> anyhow::Result<VoiceUploadResp> {
    let resp = Ntv2RichMediaResp::decode(data)?;
    let upload = resp
        .upload
        .ok_or_else(|| anyhow::anyhow!("empty upload response"))?;
    Ok(VoiceUploadResp { upload })
}

pub(super) async fn upload_private_voice(
    ctx: &ServiceContext,
    uin: i64,
    uid: String,
    voice: &LocalVoice,
) -> anyhow::Result<VoiceUploadResp> {
    let ext = ExtBizInfo {
        pic: Some(PicExtBizInfo {
            text_summary: voice.summary.clone(),
            ..Default::default()
        }),
        ptt: Some(PttExtBizInfo {
            bytes_reserve: Some(Bytes::from_static(&[0x08, 0x00, 0x38, 0x00])),
            bytes_pb_reserve: None,
            bytes_general_flags: Some(Bytes::from_static(&[
                0x9a, 0x01, 0x0b, 0xaa, 0x03, 0x08, 0x08, 0x04, 0x12, 0x04, 0x00, 0x00, 0x00, 0x00,
            ])),
            ..Default::default()
        }),
        ..Default::default()
    };
    ctx.send_request(PrivateVoiceUploadReq {
        uin,
        uid,
        file_info: voice.build_file_info()?,
        ext_biz_info: ext,
    })
    .await
}

pub(super) async fn upload_group_voice(
    ctx: &ServiceContext,
    group: i64,
    voice: &LocalVoice,
) -> anyhow::Result<VoiceUploadResp> {
    let ext = ExtBizInfo {
        pic: Some(PicExtBizInfo {
            text_summary: voice.summary.clone(),
            ..Default::default()
        }),
        ptt: Some(PttExtBizInfo {
            bytes_reserve: None,
            bytes_pb_reserve: Some(Bytes::from_static(&[0x08, 0x00, 0x38, 0x00])),
            bytes_general_flags: Some(Bytes::from_static(&[
                0x9a, 0x01, 0x07, 0xaa, 0x03, 0x04, 0x08, 0x08, 0x12, 0x00,
            ])),
            ..Default::default()
        }),
        ..Default::default()
    };
    ctx.send_request(GroupVoiceUploadReq {
        group,
        file_info: voice.build_file_info()?,
        ext_biz_info: ext,
    })
    .await
}

impl Bot {
    /// 上传私聊语音
    pub async fn upload_private_voice(
        &self,
        uin: i64,
        mut voice: LocalVoice,
    ) -> anyhow::Result<Voice> {
        let highway = self.require_highway()?;
        let uid = self.resolve_uid_required(uin)?.to_string();
        let upload_resp = upload_private_voice(&self.service, uin, uid, &voice).await?;
        let mut stream = voice
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("stream empty"))?;

        if let Some(ext) = gen_ext(&upload_resp.upload, highway.block_size() as u32) {
            highway
                .upload(
                    &self.service,
                    1007,
                    &mut stream,
                    voice.size,
                    voice.md5,
                    Some(ext.encode_to_vec().into()),
                )
                .await?;
        }

        Ok(build_voice(voice, upload_resp.upload.msg_info.unwrap_or_default()))
    }

    /// 上传群聊语音
    pub async fn upload_group_voice(
        &self,
        group: i64,
        mut voice: LocalVoice,
    ) -> anyhow::Result<Voice> {
        let highway = self.require_highway()?;
        let upload_resp = upload_group_voice(&self.service, group, &voice).await?;
        let mut stream = voice
            .stream
            .take()
            .ok_or_else(|| anyhow::anyhow!("stream empty"))?;

        if let Some(ext) = gen_ext(&upload_resp.upload, highway.block_size() as u32) {
            highway
                .upload(
                    &self.service,
                    1008,
                    &mut stream,
                    voice.size,
                    voice.md5,
                    Some(ext.encode_to_vec().into()),
                )
                .await?;
        }

        Ok(build_voice(voice, upload_resp.upload.msg_info.unwrap_or_default()))
    }
}

fn build_voice(voice: LocalVoice, msg_info: MsgInfo) -> Voice {
    let duration = voice.duration_secs();
    Voice {
        summary: voice.summary.unwrap_or_default(),
        md5: voice.md5,
        sha1: voice.sha1,
        duration,
        opaque: Some(msg_info.encode_to_vec().into()),
    }
}
