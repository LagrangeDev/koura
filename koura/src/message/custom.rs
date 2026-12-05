use std::fmt::{Display, Formatter};

use bytes::Bytes;
use koura_proto::message::v2::Elem;

use crate::{common::entity::Scene, message::MessageEncode};

/// 预留的自定义消息元素
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomElement {
    pub kind: String,
    pub payload: Bytes,
}

impl CustomElement {
    pub fn new(kind: impl Into<String>, payload: impl Into<Bytes>) -> Self {
        Self {
            kind: kind.into(),
            payload: payload.into(),
        }
    }
}

impl Display for CustomElement {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "[custom:{}]", self.kind)
    }
}

impl MessageEncode for CustomElement {
    fn encode(self, _scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        Err(anyhow::anyhow!(
            "custom element `{}` cannot be encoded directly",
            self.kind
        ))
    }
}
