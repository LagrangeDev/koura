use koura_proto::service::highway::v2::{
    C2cUserInfo, ClientMeta, CommonHead, DownloadExt, DownloadReq, ExtBizInfo, FileInfo, GroupInfo,
    IndexNode, MultiMediaReqHead, Ntv2RichMediaReq, SceneInfo, UploadInfo, UploadReq,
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
