use std::collections::VecDeque;

use koura_proto::message::v2::{Elem, Text, TextResvAttr};
use koura_types::message::{At, AtType};
use prost::Message;

use crate::{
    common::entity::Scene,
    message::{MessageDecode, MessageEncode},
};

impl MessageEncode for At {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        if let Scene::Private(_, _) = scene {
            return Err(anyhow::anyhow!("only group can send at"));
        };
        let reserve = match self.r#type {
            AtType::All => TextResvAttr {
                at_type: Some(1),
                ..Default::default()
            },
            AtType::Specific(uin, uid) => TextResvAttr {
                at_type: Some(2),
                at_member_uin: Some(uin as u64),
                at_member_uid: Some(uid),
                at_member_tinyid: Some(0),
                ..Default::default()
            },
        };
        let elems = vec![Elem {
            text: Some(Text {
                text_msg: self.display,
                pb_reserve: Some(reserve.encode_to_vec().into()),
                ..Default::default()
            }),
            ..Default::default()
        }];
        Ok(elems)
    }
}

impl MessageDecode for At {
    fn decode(
        elem: &Elem,
        _elems: &mut VecDeque<Elem>,
        _scene: &Scene,
    ) -> anyhow::Result<Option<Self>> {
        elem.text
            .as_ref()
            .filter(|text| text.attr6_buf.is_some())
            .and_then(|text| {
                text.pb_reserve.as_deref().map(|reserve| {
                    let reserve = TextResvAttr::decode(reserve)?;
                    let at_type = match reserve.at_type {
                        Some(1) => AtType::All,
                        Some(2) => AtType::Specific(
                            reserve.at_member_uin() as i64,
                            reserve.at_member_uid().to_string(),
                        ),
                        other => return Err(anyhow::anyhow!("unknown at_type: {:?}", other)),
                    };
                    Ok(Self {
                        r#type: at_type,
                        display: text.text_msg.clone(),
                    })
                })
            })
            .transpose()
    }
}
