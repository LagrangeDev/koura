use std::{io, time::Duration};

use socket2::{SockRef, TcpKeepalive};
use tokio::{net::TcpStream, time};
use tokio_util::codec::Framed;
use tracing::{debug, info, warn};

use crate::common::network::codec::LengthCodec;

const DEFAULT_SERVER: &str = "msfwifi.3g.qq.com";
const DEFAULT_PORT: u16 = 14000;

#[derive(Debug, Clone)]
pub struct NetworkConfig {
    pub addr: String,
    pub connect_timeout: Duration,
    pub write_timeout: Duration,
    pub request_timeout: Duration,
    pub sign_timeout: Duration,
    pub alive_interval: Duration,
    pub alive_timeout: Duration,
    pub keepalive_idle: Duration,
    pub keepalive_interval: Duration,
    pub stable_duration: Duration,
    #[cfg(test)]
    pub(crate) test_reconnect_delay: Option<Duration>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            addr: format!("{DEFAULT_SERVER}:{DEFAULT_PORT}"),
            connect_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(10),
            sign_timeout: Duration::from_secs(10),
            alive_interval: Duration::from_secs(10),
            alive_timeout: Duration::from_secs(10),
            keepalive_idle: Duration::from_secs(30),
            keepalive_interval: Duration::from_secs(10),
            stable_duration: Duration::from_secs(30),
            #[cfg(test)]
            test_reconnect_delay: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TcpConnector {
    config: NetworkConfig,
}

impl TcpConnector {
    pub(crate) fn new(config: NetworkConfig) -> Self {
        Self { config }
    }

    pub(crate) async fn connect(&self) -> io::Result<Framed<TcpStream, LengthCodec>> {
        let addrs: Vec<_> = match time::timeout(
            self.config.connect_timeout,
            tokio::net::lookup_host(self.config.addr.as_str()),
        )
        .await
        {
            Ok(Ok(iter)) => iter.collect(),
            Ok(Err(e)) => {
                warn!(addr = %self.config.addr, err = %e, "dns lookup failed");
                return Err(e);
            }
            Err(_) => {
                warn!(addr = %self.config.addr, "dns lookup timeout");
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "dns lookup timeout",
                ));
            }
        };

        if addrs.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                format!("no addresses resolved for {}", self.config.addr),
            ));
        }

        let mut last_err = None;
        for addr in addrs {
            match time::timeout(self.config.connect_timeout, TcpStream::connect(addr)).await {
                Ok(Ok(stream)) => {
                    self.configure_stream(&stream);
                    let peer_addr = stream
                        .peer_addr()
                        .ok()
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| addr.to_string());
                    info!(peer_addr = %peer_addr, "tcp connected");
                    return Ok(Framed::new(stream, LengthCodec));
                }
                Ok(Err(e)) => {
                    debug!(
                        addr = %addr,
                        err = %e,
                        err_kind = ?e.kind(),
                        os_code = ?e.raw_os_error(),
                        "tcp connect attempt failed"
                    );
                    last_err = Some(e);
                }
                Err(_) => {
                    debug!(addr = %addr, "tcp connect attempt timeout");
                    last_err = Some(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "tcp connect timeout",
                    ));
                }
            }
        }

        Err(last_err.unwrap_or_else(|| io::Error::other("tcp connect failed")))
    }

    fn configure_stream(&self, stream: &TcpStream) {
        if let Err(e) = stream.set_nodelay(true) {
            debug!(err = %e, "failed to set TCP_NODELAY");
        }

        let mut keepalive = TcpKeepalive::new()
            .with_time(self.config.keepalive_idle)
            .with_interval(self.config.keepalive_interval);
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
        {
            keepalive = keepalive.with_retries(3);
        }
        if let Err(e) = SockRef::from(stream).set_tcp_keepalive(&keepalive) {
            debug!(err = %e, "failed to set TCP keepalive");
        }
    }
}
