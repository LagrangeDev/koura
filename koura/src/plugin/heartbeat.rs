use std::{
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use tokio::time;
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};

use crate::{
    common::{Bot, ConnState},
    event::{BotOffline, BotOnline},
    plugin::{Plugin, PluginBuilder, PluginDeps, SessionBotExt, SessionManager},
    service::{SystemServiceExt, system::sso_heartbeat::DEFAULT_SSO_HEARTBEAT_INTERVAL},
};

const DEFAULT_MAX_CONSECUTIVE_SSO_HEARTBEAT_FAILURES: u32 = 2;

struct HeartbeatController {
    alive_interval: Duration,
    alive_timeout: Duration,
    max_consecutive_sso_failures: u32,
    alive_cancel: StdMutex<Option<CancellationToken>>,
    sso_cancel: StdMutex<Option<CancellationToken>>,
}

impl HeartbeatController {
    fn new(
        alive_interval: Duration,
        alive_timeout: Duration,
        max_consecutive_sso_failures: u32,
    ) -> Self {
        Self {
            alive_interval,
            alive_timeout,
            max_consecutive_sso_failures: max_consecutive_sso_failures.max(1),
            alive_cancel: StdMutex::new(None),
            sso_cancel: StdMutex::new(None),
        }
    }

    fn start_alive(&self, bot: &Arc<Bot>) {
        let token = bot.shutdown_token();
        {
            let mut slot = self.alive_cancel.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = slot.replace(token.clone()) {
                prev.cancel();
            }
        }

        let service = bot.service_arc();
        let alive_interval = self.alive_interval;
        let alive_timeout = self.alive_timeout;
        bot.spawn(async move {
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = time::sleep(alive_interval) => {}
                }

                let res = tokio::select! {
                    _ = token.cancelled() => break,
                    res = time::timeout(alive_timeout, service.heart_beat()) => res,
                };

                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        if token.is_cancelled() {
                            break;
                        }
                        warn!(err = %e, "alive heartbeat failed");
                        if service.conn_state() == ConnState::Connected {
                            service.force_reconnect("alive heartbeat failed");
                        }
                        break;
                    }
                    Err(_) => {
                        if token.is_cancelled() {
                            break;
                        }
                        warn!("alive heartbeat timeout");
                        if service.conn_state() == ConnState::Connected {
                            service.force_reconnect("alive heartbeat timeout");
                        }
                        break;
                    }
                }
            }
        });
    }

    fn stop_alive(&self) {
        let mut slot = self.alive_cancel.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = slot.take() {
            token.cancel();
        }
    }

    fn start_sso(&self, bot: &Arc<Bot>) {
        if bot.is_shutting_down() || !bot.is_online() {
            return;
        }
        let token = bot.shutdown_token();
        {
            let mut slot = self.sso_cancel.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = slot.replace(token.clone()) {
                prev.cancel();
            }
        }

        let service = bot.service_arc();
        let max_failures = self.max_consecutive_sso_failures;
        bot.spawn(async move {
            let mut interval = DEFAULT_SSO_HEARTBEAT_INTERVAL;
            let mut consecutive_failures = 0u32;

            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = time::sleep(interval) => {}
                }

                match service.sso_heartbeat().await {
                    Ok(next_interval) => {
                        interval = next_interval;
                        consecutive_failures = 0;
                    }
                    Err(e) => {
                        if token.is_cancelled() {
                            break;
                        }
                        consecutive_failures += 1;
                        error!(
                            err = %e,
                            consecutive_failures,
                            "sso heartbeat failed"
                        );
                        if consecutive_failures >= max_failures {
                            service.force_reconnect("sso heartbeat failed");
                            break;
                        }
                    }
                }
            }
        });
    }

    fn stop_sso(&self) {
        let mut slot = self.sso_cancel.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(token) = slot.take() {
            token.cancel();
        }
    }

    fn stop_all(&self) {
        self.stop_alive();
        self.stop_sso();
    }
}

/// Built-in heartbeat plugin driving both `Heartbeat.Alive` and `SsoHeartBeat` as standard
/// `ServiceRequest`s while keeping `PacketActor` pure transport.
#[derive(Debug, Clone)]
pub struct HeartbeatPlugin {
    alive_interval: Option<Duration>,
    alive_timeout: Option<Duration>,
    max_consecutive_sso_failures: u32,
}

impl Default for HeartbeatPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl HeartbeatPlugin {
    pub fn new() -> Self {
        Self {
            alive_interval: None,
            alive_timeout: None,
            max_consecutive_sso_failures: DEFAULT_MAX_CONSECUTIVE_SSO_HEARTBEAT_FAILURES,
        }
    }

    pub fn alive_interval(mut self, interval: Duration) -> Self {
        self.alive_interval = Some(interval);
        self
    }

    pub fn alive_timeout(mut self, timeout: Duration) -> Self {
        self.alive_timeout = Some(timeout);
        self
    }

    pub fn max_consecutive_sso_failures(mut self, count: u32) -> Self {
        self.max_consecutive_sso_failures = count.max(1);
        self
    }
}

impl Plugin for HeartbeatPlugin {
    fn name(&self) -> &'static str {
        "koura.heartbeat"
    }

    fn declare(&self, deps: &mut PluginDeps) {
        deps.after_extension::<Arc<SessionManager>>();
    }

    fn build(&self, app: &mut PluginBuilder) -> anyhow::Result<()> {
        let net = app.network_config();
        let controller = Arc::new(HeartbeatController::new(
            self.alive_interval.unwrap_or(net.alive_interval),
            self.alive_timeout.unwrap_or(net.alive_timeout),
            self.max_consecutive_sso_failures,
        ));

        let c_start = controller.clone();
        app.on_start(move |bot| {
            c_start.start_alive(bot);
        });

        let c_conn = controller.clone();
        app.on_connected(move |bot, _generation| {
            let controller = c_conn.clone();
            async move {
                controller.start_alive(&bot);
            }
        });

        let c_disc = controller.clone();
        app.on_disconnected(move |_bot, _generation, _reason| {
            c_disc.stop_all();
        });

        let c_shutdown = controller.clone();
        app.on_shutdown(move |_bot| {
            c_shutdown.stop_all();
        });

        let c_online = controller.clone();
        app.on_event::<BotOnline, _, _, anyhow::Error>(move |bot, _| {
            let controller = c_online.clone();
            async move {
                controller.start_sso(&bot);
                Ok(())
            }
        });

        let c_offline = controller;
        app.on_event::<BotOffline, _, _, anyhow::Error>(move |_bot, _| {
            let controller = c_offline.clone();
            async move {
                controller.stop_sso();
                Ok(())
            }
        });

        Ok(())
    }
}
