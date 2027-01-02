mod image_download;
mod image_upload;
mod poke;
mod send_message;
mod utils;
mod video_download;
mod video_upload;
mod voice_download;
mod voice_upload;

use std::future::Future;

use crate::{
    common::Bot,
    message::{Image, LocalImage, LocalVideo, LocalVoice, MessageChain, Video, Voice},
    service::ServiceContext,
};

pub trait MessageServiceExt {
    fn send_private_message(
        &self,
        uin: i64,
        uid: String,
        messages: MessageChain,
    ) -> impl Future<Output = anyhow::Result<u64>> + Send;
    fn send_group_message(
        &self,
        group: i64,
        messages: MessageChain,
    ) -> impl Future<Output = anyhow::Result<u64>> + Send;
    fn send_group_poke(
        &self,
        group: i64,
        uin: i64,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn send_friend_poke(&self, uin: i64) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn get_private_image_download_url(
        &self,
        uin: i64,
        uid: String,
        image: &Image,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_group_image_download_url(
        &self,
        group: i64,
        image: &Image,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_private_voice_download_url(
        &self,
        uin: i64,
        uid: String,
        voice: &Voice,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_group_voice_download_url(
        &self,
        group: i64,
        voice: &Voice,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_private_video_download_url(
        &self,
        uin: i64,
        uid: String,
        video: &Video,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_group_video_download_url(
        &self,
        group: i64,
        video: &Video,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
}

impl MessageServiceExt for ServiceContext {
    async fn send_private_message(
        &self,
        uin: i64,
        uid: String,
        messages: MessageChain,
    ) -> anyhow::Result<u64> {
        send_message::send_private_message(self, uin, uid, messages).await
    }

    async fn send_group_message(&self, group: i64, messages: MessageChain) -> anyhow::Result<u64> {
        send_message::send_group_message(self, group, messages).await
    }

    async fn send_group_poke(&self, group: i64, uin: i64) -> anyhow::Result<()> {
        poke::send_group_poke(self, group, uin).await
    }

    async fn send_friend_poke(&self, uin: i64) -> anyhow::Result<()> {
        poke::send_friend_poke(self, uin).await
    }

    async fn get_private_image_download_url(
        &self,
        uin: i64,
        uid: String,
        image: &Image,
    ) -> anyhow::Result<String> {
        image_download::get_private_image_download_url(self, uin, uid, image).await
    }

    async fn get_group_image_download_url(
        &self,
        group: i64,
        image: &Image,
    ) -> anyhow::Result<String> {
        image_download::get_group_image_download_url(self, group, image).await
    }

    async fn get_private_voice_download_url(
        &self,
        uin: i64,
        uid: String,
        voice: &Voice,
    ) -> anyhow::Result<String> {
        voice_download::get_private_voice_download_url(self, uin, uid, voice).await
    }

    async fn get_group_voice_download_url(
        &self,
        group: i64,
        voice: &Voice,
    ) -> anyhow::Result<String> {
        voice_download::get_group_voice_download_url(self, group, voice).await
    }

    async fn get_private_video_download_url(
        &self,
        uin: i64,
        uid: String,
        video: &Video,
    ) -> anyhow::Result<String> {
        video_download::get_private_video_download_url(self, uin, uid, video).await
    }

    async fn get_group_video_download_url(
        &self,
        group: i64,
        video: &Video,
    ) -> anyhow::Result<String> {
        video_download::get_group_video_download_url(self, group, video).await
    }
}

/// High-level messaging & rich-media operations on [`Bot`].
pub trait MessageBotExt {
    fn send_private_message(
        &self,
        uin: i64,
        messages: MessageChain,
    ) -> impl Future<Output = anyhow::Result<u64>> + Send;
    fn send_group_message(
        &self,
        group: i64,
        messages: MessageChain,
    ) -> impl Future<Output = anyhow::Result<u64>> + Send;
    fn send_group_poke(
        &self,
        group: i64,
        uin: i64,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn send_friend_poke(&self, uin: i64) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn upload_private_image(
        &self,
        uin: i64,
        image: LocalImage,
    ) -> impl Future<Output = anyhow::Result<Image>> + Send;
    fn upload_group_image(
        &self,
        group: i64,
        image: LocalImage,
    ) -> impl Future<Output = anyhow::Result<Image>> + Send;
    fn get_private_image_download_url(
        &self,
        uin: i64,
        image: &Image,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_group_image_download_url(
        &self,
        group: i64,
        image: &Image,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn upload_private_voice(
        &self,
        uin: i64,
        voice: LocalVoice,
    ) -> impl Future<Output = anyhow::Result<Voice>> + Send;
    fn upload_group_voice(
        &self,
        group: i64,
        voice: LocalVoice,
    ) -> impl Future<Output = anyhow::Result<Voice>> + Send;
    fn get_private_voice_download_url(
        &self,
        uin: i64,
        voice: &Voice,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_group_voice_download_url(
        &self,
        group: i64,
        voice: &Voice,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn upload_private_video(
        &self,
        uin: i64,
        video: LocalVideo,
    ) -> impl Future<Output = anyhow::Result<Video>> + Send;
    fn upload_group_video(
        &self,
        group: i64,
        video: LocalVideo,
    ) -> impl Future<Output = anyhow::Result<Video>> + Send;
    fn get_private_video_download_url(
        &self,
        uin: i64,
        video: &Video,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn get_group_video_download_url(
        &self,
        group: i64,
        video: &Video,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;
}

impl MessageBotExt for Bot {
    async fn send_private_message(&self, uin: i64, messages: MessageChain) -> anyhow::Result<u64> {
        let uid = self.resolve_uid_required(uin)?.to_string();
        self.service()
            .send_private_message(uin, uid, messages)
            .await
    }

    async fn send_group_message(&self, group: i64, messages: MessageChain) -> anyhow::Result<u64> {
        self.service().send_group_message(group, messages).await
    }

    async fn send_group_poke(&self, group: i64, uin: i64) -> anyhow::Result<()> {
        self.service().send_group_poke(group, uin).await
    }

    async fn send_friend_poke(&self, uin: i64) -> anyhow::Result<()> {
        self.service().send_friend_poke(uin).await
    }

    async fn upload_private_image(&self, uin: i64, image: LocalImage) -> anyhow::Result<Image> {
        image_upload::bot_upload_private_image(self, uin, image).await
    }

    async fn upload_group_image(&self, group: i64, image: LocalImage) -> anyhow::Result<Image> {
        image_upload::bot_upload_group_image(self, group, image).await
    }

    async fn get_private_image_download_url(
        &self,
        uin: i64,
        image: &Image,
    ) -> anyhow::Result<String> {
        let uid = self.resolve_uid_required(uin)?.to_string();
        self.service()
            .get_private_image_download_url(uin, uid, image)
            .await
    }

    async fn get_group_image_download_url(
        &self,
        group: i64,
        image: &Image,
    ) -> anyhow::Result<String> {
        self.service()
            .get_group_image_download_url(group, image)
            .await
    }

    async fn upload_private_voice(&self, uin: i64, voice: LocalVoice) -> anyhow::Result<Voice> {
        voice_upload::bot_upload_private_voice(self, uin, voice).await
    }

    async fn upload_group_voice(&self, group: i64, voice: LocalVoice) -> anyhow::Result<Voice> {
        voice_upload::bot_upload_group_voice(self, group, voice).await
    }

    async fn get_private_voice_download_url(
        &self,
        uin: i64,
        voice: &Voice,
    ) -> anyhow::Result<String> {
        let uid = self.resolve_uid_required(uin)?.to_string();
        self.service()
            .get_private_voice_download_url(uin, uid, voice)
            .await
    }

    async fn get_group_voice_download_url(
        &self,
        group: i64,
        voice: &Voice,
    ) -> anyhow::Result<String> {
        self.service()
            .get_group_voice_download_url(group, voice)
            .await
    }

    async fn upload_private_video(&self, uin: i64, video: LocalVideo) -> anyhow::Result<Video> {
        video_upload::bot_upload_private_video(self, uin, video).await
    }

    async fn upload_group_video(&self, group: i64, video: LocalVideo) -> anyhow::Result<Video> {
        video_upload::bot_upload_group_video(self, group, video).await
    }

    async fn get_private_video_download_url(
        &self,
        uin: i64,
        video: &Video,
    ) -> anyhow::Result<String> {
        let uid = self.resolve_uid_required(uin)?.to_string();
        self.service()
            .get_private_video_download_url(uin, uid, video)
            .await
    }

    async fn get_group_video_download_url(
        &self,
        group: i64,
        video: &Video,
    ) -> anyhow::Result<String> {
        self.service()
            .get_group_video_download_url(group, video)
            .await
    }
}
