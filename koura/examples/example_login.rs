use std::time::Duration;

use bytes::Bytes;
use koura::{
    message::{Element, LocalImage, LocalVoice, MessageChain},
    prelude::*,
    service::{login::QrcodeState, system::Reaction},
};
use koura_media::{MediaSource, silk};
#[cfg(feature = "opentelemetry")]
use opentelemetry::{KeyValue, global};
#[cfg(feature = "opentelemetry")]
use opentelemetry_otlp::WithExportConfig;
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::logs;
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::{
    Resource,
    metrics::{PeriodicReader, SdkMeterProvider},
};
use tokio::{fs, time};
use tracing::{Level, debug, error, info, warn};
use tracing_subscriber::fmt::time::LocalTime;
#[cfg(feature = "opentelemetry")]
use tracing_subscriber::{
    Layer,
    filter::{LevelFilter, Targets},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

async fn load_or_init_device(
    path: &str,
    init: impl FnOnce() -> DeviceInfo,
) -> anyhow::Result<DeviceInfo> {
    match fs::read_to_string(path).await {
        Ok(content) => Ok(serde_json::from_str(&content)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let device = init();
            fs::write(path, serde_json::to_string_pretty(&device)?).await?;
            Ok(device)
        }
        Err(err) => Err(err.into()),
    }
}

async fn on_session_updated(_ctx: Context, msg: SessionUpdated) -> anyhow::Result<()> {
    FileSessionStore::new("./session.bin")
        .save(&msg.session)
        .await?;
    println!("on_session_updated: uin: {}", msg.session.uin());
    Ok(())
}

async fn on_group_message(ctx: Context, msg: GroupMessageEvent) -> anyhow::Result<()> {
    info!("on_group_message:{}: msg: {}", msg.member_uin, msg.message);

    for message in &msg.message.messages {
        match message {
            Element::Image(img) => {
                info!("image subtype:{}", img.sub_type);
                let url = ctx
                    .bot()
                    .get_group_image_download_url(msg.group_uin, img)
                    .await?;
                info!("image url: {}", url);
            }
            Element::SuperFace(face) => {
                info!("SuperFace:{:?}", face)
            }
            Element::QFace(face) => {
                info!("QFace:{:?}", face)
            }
            Element::At(at) => {
                info!("At:{:?}", at)
            }
            Element::Video(video) => {
                info!("Video:{:?}", video);
                let url = ctx
                    .bot()
                    .get_group_video_download_url(msg.group_uin, video)
                    .await?;
                info!("video url: {}", url);
            }
            _ => {}
        }
    }

    if msg.member_uin == ctx.bot().uin() {
        return Ok(());
    }
    let bot = ctx.bot();
    if msg.message.to_string() == "react" {
        let _ = bot
            .add_group_reaction(msg.group_uin, msg.message.sequence, Reaction::FACE(32))
            .await;
        time::sleep(Duration::from_secs(3)).await;
        let _ = bot
            .remove_group_reaction(msg.group_uin, msg.message.sequence, Reaction::FACE(32))
            .await;
    }
    if msg.message.to_string() == "114514" {
        if let Err(e) = bot
            .send_group_message(msg.group_uin, MessageChain::new().text("1919810"))
            .await
        {
            error!("send_group_message error: {:?}", e)
        }
        let groups = bot.fetch_groups().await.unwrap();
        println!("groups: {:?}", groups);
        let range = bot.get_robot_uin_range().await?;
        println!("range: {:?}", range);
    }
    if msg.message.to_string() == "voice" {
        let encoded = silk::encode(MediaSource::path("test.wav")).await.unwrap();
        let local_voice = LocalVoice::from_bytes(encoded.data).await.unwrap();
        if let Ok(voice) = bot
            .upload_private_voice(msg.member_uin, local_voice)
            .await
            .inspect_err(|err| error!("upload_private_voice error: {:?}", err))
        {
            debug!("upload_private_voice response: {:?}", voice);
            if let Err(e) = bot
                .send_private_message(msg.member_uin, MessageChain::new().voice(voice))
                .await
            {
                error!("send_private_message error: {:?}", e)
            }
        }
    }

    if msg.message.to_string() == "poke" {
        bot.send_group_poke(msg.group_uin, msg.member_uin).await?;
        bot.send_friend_poke(msg.member_uin).await?;
    }

    if msg.message.to_string() == "img" {
        let image = LocalImage::from_path("./temp.jpg")
            .await
            .unwrap()
            .sub_type(1);
        if let Ok(img) = bot
            .upload_private_image(msg.member_uin, image)
            .await
            .inspect_err(|e| error!("upload_private_image error: {:?}", e))
        {
            debug!("uploaded image: {:?}", img);
            if let Err(e) = bot
                .send_private_message(msg.member_uin, MessageChain::new().image(img))
                .await
            {
                error!("send_group_message error: {:?}", e)
            }
        } else {
            warn!("upload failed")
        }
    }
    Ok(())
}

async fn on_private_message(ctx: Context, msg: PrivateMessageEvent) -> anyhow::Result<()> {
    let bot = ctx.bot();
    info!("on_private_message:{}: msg: {}", msg.uin, msg.message);
    for message in &msg.message.messages {
        match message {
            Element::Image(img) => {
                info!("image subtype:{}", img.sub_type);
                let url_res = bot.get_private_image_download_url(msg.uin, img).await;
                info!("url_res: {:?}", url_res);
            }
            Element::SuperFace(face) => {
                info!("SuperFace:{:?}", face)
            }
            Element::QFace(face) => {
                info!("QFace:{:?}", face)
            }
            Element::At(at) => {
                info!("At:{:?}", at)
            }
            Element::Voice(voice) => {
                info!("Voice:{:?}", voice);
                let url_res = bot.get_private_voice_download_url(msg.uin, voice).await;
                info!("url_res: {:?}", url_res);
            }
            Element::Video(video) => {
                info!("Video:{:?}", video);
                let url_res = bot.get_private_video_download_url(msg.uin, video).await;
                info!("video url_res: {:?}", url_res);
            }
            _ => {}
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    #[cfg(not(feature = "opentelemetry"))]
    tracing_subscriber::fmt()
        .with_timer(LocalTime::rfc_3339())
        .with_max_level(Level::DEBUG)
        .init();
    let app_info = AppInfo {
        current_version: "7.0.1-52892".to_string(),
        pt_version: "2.0.0".to_string(),
        sso_version: 23,
        package_name: "com.tencent.qq".to_string(),
        apk_signature_md5: Bytes::from_static("com.tencent.qq".as_bytes()),
        sdk_info: WtLoginSdkInfo {
            sdk_build_time: 0,
            sdk_version: "nt.wtlogin.0.0.1".to_string(),
            misc_bitmap: 12058620,
            sub_sigmap: 0,
            main_sigmap: Sig::WLOGIN_ST_WEB
                | Sig::WLOGIN_A2
                | Sig::WLOGIN_ST
                | Sig::WLOGIN_S_KEY
                | Sig::WLOGIN_V_KEY
                | Sig::WLOGIN_D2
                | Sig::WLOGIN_SID
                | Sig::WLOGIN_PS_KEY
                | Sig::WLOGIN_DA2
                | Sig::WLOGIN_PT4_TOKEN,
        },
        app_id: 1600001602,
        sub_app_id: 537382844,
        qua: "V1_MAC_NQ_7.0.1_52892_GW_B".to_string(),
        app_client_version: 52892,
        protocol: Protocol::MacOs,
    };

    #[cfg(feature = "opentelemetry")]
    let resource = Resource::builder()
        .with_attributes([KeyValue::new("service.name", "koura")])
        .build();

    #[cfg(feature = "opentelemetry")]
    let metrics_provider = {
        let metrics_exporter = opentelemetry_otlp::MetricExporter::builder()
            .with_http()
            .with_endpoint("http://192.168.3.96:30318/v1/metrics")
            .build()?;

        let reader = PeriodicReader::builder(metrics_exporter)
            .with_interval(Duration::from_secs(10))
            .build();

        let metrics_provider = SdkMeterProvider::builder()
            .with_resource(resource.clone())
            .with_reader(reader)
            .build();

        global::set_meter_provider(metrics_provider.clone());
        metrics_provider
    };

    #[cfg(feature = "opentelemetry")]
    {
        let fmt_layer = tracing_subscriber::fmt::layer()
            .with_timer(LocalTime::rfc_3339()) // 使用本地时间
            .with_writer(std::io::stdout)
            .with_filter(LevelFilter::TRACE);
        let log_exporter = opentelemetry_otlp::LogExporter::builder()
            .with_http()
            .with_endpoint("http://192.168.3.96:30318/v1/logs")
            .build()?;

        let log_provider = logs::SdkLoggerProvider::builder()
            .with_resource(resource.clone())
            .with_batch_exporter(log_exporter)
            .build();
        let otel_log_filter = Targets::new()
            .with_default(Level::INFO)
            .with_target("hyper_util", Level::WARN)
            .with_target("reqwest", Level::WARN)
            .with_target("opentelemetry-otlp", Level::WARN)
            .with_target("opentelemetry_sdk", Level::WARN)
            .with_target(env!("CARGO_PKG_NAME"), Level::DEBUG);
        let otel_log_layer =
            opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(&log_provider)
                .with_filter(otel_log_filter);
        tracing_subscriber::registry()
            .with(fmt_layer)
            .with(otel_log_layer)
            .init();
    }

    let device_info =
        load_or_init_device("device.json", || DeviceInfo::random("Mac", "", "", "mac")).await?;
    let session_store = FileSessionStore::new("session.bin");
    let session = session_store.load_or_init().await?;

    let app = App::new()
        .on_session_updated(on_session_updated)
        .on_group_message(on_group_message)
        .on_private_message(on_private_message);

    let bot = Bot::builder(app_info, device_info)
        .plugins(StandardPlugins::new().session(session))
        .sign_provider(Box::new(GenericSign::new(
            std::env::var("KOURA_SIGN_URL")?,
            "",
        )))
        .app(app)
        .run()
        .await?;

    let sessionx = bot.key_exchange().await?;
    println!("Session X: {:?}", sessionx);

    if !bot.can_fast_login() {
        info!("login");
        let qr = bot.fetch_qrcode(2).await?;
        fs::write("./qrcode.png", qr.image).await?;

        loop {
            time::sleep(Duration::from_secs(1)).await;
            let state = bot.get_qrcode_result(qr.sig.clone()).await?;
            info!("QR code result: {:?}", state);
            if state == QrcodeState::Confirmed {
                break;
            }
        }

        match bot.qrcode_login().await {
            Ok(_) => {
                info!("login successful!");
            }
            Err(err) => {
                error!("login failed: {}", err);
            }
        }
    }

    if let Err(err) = bot.online().await {
        anyhow::bail!("{}", err);
    }

    bot.refresh_friends().await?;

    tokio::signal::ctrl_c().await?;
    bot.shutdown().await;
    #[cfg(feature = "opentelemetry")]
    metrics_provider.force_flush()?;
    Ok(())
}
