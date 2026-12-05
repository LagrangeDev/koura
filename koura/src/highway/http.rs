use async_trait::async_trait;
use bytes::Bytes;
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT_ENCODING, HeaderMap, HeaderValue, USER_AGENT},
};

use crate::highway::{HighwayFrame, HighwayTransport, HighwayTransportError, HighwayUploadTarget};

/// Default HTTP/1.1 Highway transport posting frames to `/cgi-bin/httpconn`.
#[derive(Debug, Clone)]
pub struct HttpHighwayTransport {
    client: Client,
}

impl Default for HttpHighwayTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpHighwayTransport {
    pub fn new() -> Self {
        let headers = HeaderMap::from_iter([
            (ACCEPT_ENCODING, HeaderValue::from_static("identity")),
            (
                USER_AGENT,
                HeaderValue::from_static("Mozilla/5.0 (compatible; MSIE 10.0; Windows NT 6.2)"),
            ),
        ]);
        let client = Client::builder()
            .no_proxy()
            .default_headers(headers)
            .build()
            .expect("failed to build default highway http client");
        Self { client }
    }

    pub fn with_client(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait]
impl HighwayTransport for HttpHighwayTransport {
    fn name(&self) -> &'static str {
        "http"
    }

    async fn send_frame(
        &self,
        target: &HighwayUploadTarget,
        frame: HighwayFrame,
    ) -> Result<Bytes, HighwayTransportError> {
        let url = format!(
            "http://{}/cgi-bin/httpconn?htcmd=0x6FF0087&uin={}",
            target.server, target.uin
        );
        let resp = self
            .client
            .post(&url)
            .body(frame.encode())
            .send()
            .await
            .map_err(|e| HighwayTransportError::Retryable(e.into()))?;

        let status = resp.status();
        if !status.is_success() {
            let err = anyhow::anyhow!(
                "highway http upload failed on {}: status {}",
                target.server,
                status
            );
            if status.is_server_error()
                || status == StatusCode::REQUEST_TIMEOUT
                || status == StatusCode::TOO_MANY_REQUESTS
            {
                return Err(HighwayTransportError::Retryable(err));
            }
            return Err(HighwayTransportError::Fatal(err));
        }

        resp.bytes()
            .await
            .map_err(|e| HighwayTransportError::Retryable(e.into()))
    }
}
