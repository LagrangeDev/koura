mod client;
mod http;
mod transport;

use std::{sync::Arc, time::Duration};

pub use client::{
    DEFAULT_BLOCK_SIZE, DEFAULT_MAX_UPLOAD_CONCURRENCY, DEFAULT_SERVICE_TYPE, DEFAULT_TICKET_TTL,
    HighwayClient, HighwayConfig,
};
pub use http::HttpHighwayTransport;
pub use transport::{
    HighwayFrame, HighwayTransport, HighwayTransportError, HighwayUploadTarget,
};

use crate::{
    common::Bot,
    plugin::{Plugin, PluginBuilder, PluginDeps},
};

/// Extension trait exposing [`HighwayPlugin`]'s [`HighwayClient`] on [`Bot`].
pub trait HighwayBotExt {
    fn highway(&self) -> Option<&Arc<HighwayClient>>;
}

impl HighwayBotExt for Bot {
    fn highway(&self) -> Option<&Arc<HighwayClient>> {
        self.extensions().get::<Arc<HighwayClient>>()
    }
}

pub(crate) fn require_bot_highway(bot: &Bot) -> anyhow::Result<&Arc<HighwayClient>> {
    bot.highway()
        .ok_or_else(|| anyhow::anyhow!("HighwayPlugin is not registered"))
}

/// Highway rich-media upload plugin providing `Arc<HighwayClient>` with a pluggable
/// [`HighwayTransport`] (defaulting to [`HttpHighwayTransport`]).
#[derive(Debug)]
pub struct HighwayPlugin {
    transport: Arc<dyn HighwayTransport>,
    config: HighwayConfig,
}

impl Default for HighwayPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl HighwayPlugin {
    pub fn new() -> Self {
        Self {
            transport: Arc::new(HttpHighwayTransport::new()),
            config: HighwayConfig::default(),
        }
    }

    pub fn with_transport(transport: impl HighwayTransport) -> Self {
        Self {
            transport: Arc::new(transport),
            config: HighwayConfig::default(),
        }
    }

    pub fn config(mut self, config: HighwayConfig) -> Self {
        self.config = config;
        self
    }

    pub fn block_size(mut self, block_size: usize) -> Self {
        self.config.block_size = block_size;
        self
    }

    pub fn max_concurrency(mut self, max_concurrency: usize) -> Self {
        self.config.max_concurrency = max_concurrency;
        self
    }

    pub fn ticket_ttl(mut self, ticket_ttl: Duration) -> Self {
        self.config.ticket_ttl = ticket_ttl;
        self
    }

    pub fn service_type(mut self, service_type: u32) -> Self {
        self.config.service_type = service_type;
        self
    }
}

impl Plugin for HighwayPlugin {
    fn name(&self) -> &'static str {
        "koura.highway"
    }

    fn declare(&self, deps: &mut PluginDeps) {
        deps.provides::<Arc<HighwayClient>>();
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        let client = Arc::new(HighwayClient::from_arc(
            self.transport.clone(),
            self.config.clone(),
        ));
        app.insert_extension(client);
        Ok(())
    }
}
