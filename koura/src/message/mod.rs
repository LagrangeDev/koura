mod at;
mod face;
mod image;
mod text;
mod utils;
mod video;
mod voice;

use std::{collections::VecDeque, fmt::Display};

use anyhow::Context;
use bytes::Bytes;
use koura_proto::{
    message::v2::{ContentHead, Elem, MessageBody},
    service::highway::v2::FileInfo,
};
pub use koura_types::message::{
    At, AtType, BotMessage, Element, Image, ImageFormat, MessageChain, QFace, Roshambo, SuperFace,
    Text, Video, Voice,
};
use tracing::debug;

use crate::common::entity::Scene;
pub(crate) use crate::message::video::primary_video_index;
pub use crate::message::{image::LocalImage, video::LocalVideo, voice::LocalVoice};

pub(crate) trait MessageEncode: Sized + Display {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>>;
}

pub(crate) trait MessageDecode: Sized + Display {
    fn decode(
        elem: &Elem,
        elems: &mut VecDeque<Elem>,
        scene: &Scene,
    ) -> anyhow::Result<Option<Self>>;
}

pub(crate) trait MessageDecodeCommonElem: Sized + Display {
    const SERVICE_TYPE: u32;
    const CATEGORY: u32;

    fn decode_common_elem(
        pb_elem: Bytes,
        elem: Elem,
        elems: &mut VecDeque<Elem>,
        scene: &Scene,
    ) -> anyhow::Result<Option<Self>>;
}

pub(crate) trait RichMedia {
    const REQUEST_TYPE: u32;
    const BUSINESS_TYPE: u32;
}

pub(crate) trait RichMediaExt: RichMedia {
    fn build_file_info(&self) -> anyhow::Result<FileInfo>;
}

impl MessageEncode for Element {
    fn encode(self, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
        match self {
            Self::At(at) => at.encode(scene),
            Self::Text(text) => text.encode(scene),
            Self::QFace(face) => face.encode(scene),
            Self::SuperFace(face) => face.encode(scene),
            Self::Image(image) => image.encode(scene),
            Self::Voice(voice) => voice.encode(scene),
            Self::Video(video) => video.encode(scene),
        }
    }
}

pub(crate) fn encode_chain(chain: MessageChain, scene: &Scene) -> anyhow::Result<Vec<Elem>> {
    let len = chain.len();
    chain
        .into_iter()
        .try_fold(Vec::with_capacity(len), |mut acc, elem| {
            acc.extend(elem.encode(scene).context("failed to encode elem")?);
            Ok(acc)
        })
}

macro_rules! decode_messages {
    ($source:expr, $data:expr, $chain:expr, [ $($msg_type:ident),* ], [ $($msg_type_common_elem:ident),* ]) => {
        while let Some(elem) = $data.pop_front() {
            if let Some((Some(service_type), Some(business_type))) = elem
                .common_elem
                .as_ref()
                .map(|c| (c.service_type, c.business_type))
            {
                let pb_elem = elem
                    .common_elem
                    .as_ref()
                    .and_then(|common_elem| common_elem.pb_elem.clone())
                    .unwrap_or_default();
                debug!(service_type = service_type, business_type = business_type, "decode message");
                match (service_type, business_type % 10) {
                    $(
                        ($msg_type_common_elem::SERVICE_TYPE, $msg_type_common_elem::CATEGORY) => {
                            if let Some(message) = $msg_type_common_elem::decode_common_elem(pb_elem, elem, &mut $data, $source)
                                .with_context(|| format!("failed to decode common_elem message: {}", stringify!($msg_type_common_elem)))?
                            {
                                $chain.push(Element::$msg_type_common_elem(message));
                            }
                        }
                    )*
                    (service_type, category) => {
                        debug!(service_type = service_type, category = category, "unknown message")
                    }
                }
                continue;
            } else {
                $(
                    if let Some(message) = $msg_type::decode(&elem, &mut $data, $source)
                        .with_context(|| format!("failed to decode message: {}", stringify!($msg_type)))?
                    {
                        $chain.push(Element::$msg_type(message));
                        continue;
                    }
                )*
            }
        }
    };
}

pub(crate) fn decode_message(
    scene: Scene,
    content_head: ContentHead,
    message_body: MessageBody,
) -> anyhow::Result<BotMessage> {
    let chain = if let Some(elems) = message_body.rich_text.map(|rich_text| rich_text.elems) {
        parse_elements(&scene, elems)?
    } else {
        MessageChain::default()
    };

    Ok(BotMessage {
        random: content_head.random.unwrap_or_default(),
        sequence: content_head.sequence.unwrap_or_default(),
        client_sequence: content_head.client_sequence.unwrap_or_default(),
        message_id: content_head.msg_uid.unwrap_or_default(),
        scene,
        messages: chain,
    })
}

pub(crate) fn parse_elements(scene: &Scene, elems: Vec<Elem>) -> anyhow::Result<MessageChain> {
    let mut elems = VecDeque::from(elems);
    let mut chain = MessageChain::default();

    decode_messages!(
        scene,
        elems,
        chain,
        [At, Text, QFace, Image],
        [QFace, SuperFace, Image, Voice, Video]
    );

    Ok(chain)
}
