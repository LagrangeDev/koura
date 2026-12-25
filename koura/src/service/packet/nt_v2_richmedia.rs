use std::net::Ipv4Addr;

use bytes::Bytes;
use koura_proto::service::highway::v2::{
    C2cUserInfo, ClientMeta, CommonHead, DownloadExt, DownloadReq, ExtBizInfo, FileInfo, GroupInfo,
    IPv4, IndexNode, MultiMediaReqHead, NtHighwayDomain, NtHighwayHash, NtHighwayIPv4,
    NtHighwayNetwork, Ntv2RichMediaHighwayExt, Ntv2RichMediaReq, SceneInfo, SubFileInfo,
    UploadInfo, UploadReq, UploadResp,
};

use crate::{common::entity::Scene, message::RichMedia};

pub(crate) fn build_upload_request<M: RichMedia>(
    scene: Scene,
    file_info: FileInfo,
    ext_biz_info: ExtBizInfo,
) -> anyhow::Result<Ntv2RichMediaReq> {
    build_upload_request_with_sub_files::<M>(scene, file_info, Vec::new(), ext_biz_info)
}

pub(crate) fn build_upload_request_with_sub_files<M: RichMedia>(
    scene: Scene,
    file_info: FileInfo,
    sub_files: Vec<(u32, FileInfo)>,
    ext_biz_info: ExtBizInfo,
) -> anyhow::Result<Ntv2RichMediaReq> {
    let scene_type = scene.business_type();
    let mut upload_info = Vec::with_capacity(1 + sub_files.len());
    upload_info.push(UploadInfo {
        file_info: Some(file_info),
        sub_file_type: Some(0),
    });
    for (sub_file_type, sub_file_info) in sub_files {
        upload_info.push(UploadInfo {
            file_info: Some(sub_file_info),
            sub_file_type: Some(sub_file_type),
        });
    }

    let req = Ntv2RichMediaReq {
        req_head: Some(build_head::<M>(100, scene)),
        upload: Some(UploadReq {
            upload_info,
            try_fast_upload_completed: Some(true),
            srv_send_msg: Some(false),
            client_random_id: Some(rand::random()),
            compat_q_msg_scene_type: Some(scene_type),
            client_seq: Some(10),
            ext_biz_info: Some(ext_biz_info),
            no_need_compat_msg: Some(true),
        }),
        ..Default::default()
    };
    Ok(req)
}

pub(crate) fn build_download_request<M: RichMedia>(
    node: IndexNode,
    ext: Option<DownloadExt>,
    scene: Scene,
) -> anyhow::Result<Ntv2RichMediaReq> {
    Ok(Ntv2RichMediaReq {
        req_head: build_head::<M>(200, scene).into(),
        download: Some(DownloadReq {
            node: Some(node),
            download: ext,
        }),
        ..Default::default()
    })
}

pub(crate) fn build_head<M: RichMedia>(cmd: u32, scene: Scene) -> MultiMediaReqHead {
    MultiMediaReqHead {
        common: Some(CommonHead {
            request_id: Some(1),
            command: Some(cmd),
        }),
        scene: Some(build_scene_info(scene, M::REQUEST_TYPE, M::BUSINESS_TYPE)),
        client: Some(ClientMeta {
            agent_type: Some(2),
        }),
    }
}

pub(crate) fn build_scene_info(scene: Scene, request_type: u32, business_type: u32) -> SceneInfo {
    let mut scene_info = SceneInfo {
        request_type: Some(request_type),
        business_type: Some(business_type),
        ..Default::default()
    };
    match scene {
        Scene::Private(_uin, uid) => {
            scene_info.scene_type = Some(1);
            scene_info.c2_c = Some(C2cUserInfo {
                target_uid: Some(uid),
                account_type: Some(2),
            });
        }
        Scene::Group(uin) => {
            scene_info.scene_type = Some(2);
            scene_info.group = Some(GroupInfo {
                group_uin: Some(uin),
            })
        }
    };
    scene_info
}

fn build_highway_ext(
    upload_resp: &UploadResp,
    ukey: Option<&str>,
    ipv4s: &[IPv4],
    block_size: u32,
    file_sha1: Vec<Bytes>,
) -> Option<Ntv2RichMediaHighwayExt> {
    let ukey = ukey.filter(|k| !k.is_empty())?.to_owned();
    let msg_info = upload_resp.msg_info.as_ref()?;
    let index = msg_info.msg_info_body.first()?.index.as_ref()?;

    Some(Ntv2RichMediaHighwayExt {
        file_uuid: index.file_uuid.clone(),
        u_key: Some(ukey),
        network: Some(NtHighwayNetwork {
            i_pv4s: ipv4s
                .iter()
                .filter_map(|x| {
                    let ip = Ipv4Addr::from(x.out_ip?.to_le_bytes()).to_string();
                    Some(NtHighwayIPv4 {
                        domain: Some(NtHighwayDomain {
                            is_enable: Some(true),
                            ip: Some(ip),
                        }),
                        port: x.out_port,
                    })
                })
                .collect(),
        }),
        msg_info_body: msg_info.msg_info_body.clone(),
        block_size: Some(block_size),
        hash: Some(NtHighwayHash { file_sha1 }),
    })
}

pub(crate) fn gen_ext(
    upload_resp: &UploadResp,
    block_size: u32,
) -> Option<Ntv2RichMediaHighwayExt> {
    let msg_info = upload_resp.msg_info.as_ref()?;
    let index = msg_info.msg_info_body.first()?.index.as_ref()?;
    let sha1_hex = index.info.as_ref()?.file_sha1();
    let sha1: Bytes = hex::decode(sha1_hex).ok()?.into();
    gen_ext_with_hashes(upload_resp, block_size, vec![sha1])
}

pub(crate) fn gen_ext_with_hashes(
    upload_resp: &UploadResp,
    block_size: u32,
    file_sha1: Vec<Bytes>,
) -> Option<Ntv2RichMediaHighwayExt> {
    build_highway_ext(
        upload_resp,
        upload_resp.u_key.as_deref(),
        &upload_resp.i_pv4s,
        block_size,
        file_sha1,
    )
}

pub(crate) fn gen_sub_ext(
    upload_resp: &UploadResp,
    sub_file_info: &SubFileInfo,
    block_size: u32,
    file_sha1: Vec<Bytes>,
) -> Option<Ntv2RichMediaHighwayExt> {
    build_highway_ext(
        upload_resp,
        sub_file_info.u_key.as_deref(),
        &sub_file_info.i_pv4s,
        block_size,
        file_sha1,
    )
}
