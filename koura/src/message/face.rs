use std::collections::VecDeque;

use bytes::Bytes;
use koura_proto::message::v2::{CommonElem, Elem, QFaceExtra, QSmallFaceExtra};
use koura_types::message::{QFace, SuperFace};
use prost::Message;

use crate::{
    common::entity::Scene,
    message::{MessageDecode, MessageDecodeCommonElem, MessageEncode},
};

impl MessageEncode for QFace {
    fn encode(self, _scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let reserve = QSmallFaceExtra {
            face_id: Some(self.face_id),
            ..Default::default()
        }
        .encode_to_vec();
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(33),
                pb_elem: Some(reserve.into()),
                business_type: Some(1),
            }),
            ..Default::default()
        }];
        Ok(elems)
    }
}

impl MessageDecode for QFace {
    fn decode(
        elem: &Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let res = elem
            .face
            .as_ref()
            .filter(|f| f.old.is_some())
            .map(|f| Self {
                face_id: f.index.unwrap_or_default() as u32,
                display: None,
            });
        Ok(res)
    }
}

impl MessageDecodeCommonElem for QFace {
    const SERVICE_TYPE: u32 = 33;
    const CATEGORY: u32 = 1;

    fn decode_common_elem(
        pb_elem: Bytes,
        _elem: Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let q_face = QSmallFaceExtra::decode(pb_elem)?;
        Ok(Some(Self {
            face_id: q_face.face_id(),
            display: Some(q_face.preview().to_string()),
        }))
    }
}

impl MessageEncode for SuperFace {
    fn encode(self, _scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        let reserve = QFaceExtra {
            pack_id: Some("1".to_string()),
            sticker_id: Some("8".to_string()),
            qsid: Some(self.face_id as i32),
            source_type: Some(1),
            sticker_type: self.sticker_type,
            result_id: self.result_id,
            text: None,
            random_type: Some(1),
        };
        let elems = vec![Elem {
            common_elem: Some(CommonElem {
                service_type: Some(37),
                pb_elem: Some(reserve.encode_to_vec().into()),
                business_type: Some(1),
            }),
            ..Default::default()
        }];
        Ok(elems)
    }
}

impl MessageDecodeCommonElem for SuperFace {
    const SERVICE_TYPE: u32 = 37;
    const CATEGORY: u32 = 1;

    fn decode_common_elem(
        pb_elem: Bytes,
        _elem: Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        let q_face = QFaceExtra::decode(pb_elem)?;
        Ok(Some(Self {
            face_id: q_face.qsid.unwrap_or_default() as u32,
            result_id: q_face.result_id,
            sticker_type: q_face.sticker_type,
            display: q_face.text,
        }))
    }
}
