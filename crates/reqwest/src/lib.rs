//! # tierswitch-reqwest
//!
//! The reference [`Transport`], on `reqwest`: the response is handed back as
//! soon as its headers came, its body streamed as it comes.

use std::time::Duration;

use futures_util::StreamExt as _;
use tierswitch_core::application::{Method, Request, Response, Transport, TransportError};

/// The transport, over one `reqwest` client (its connections are pooled).
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// A transport whose requests say they come from `user_agent`.
    pub fn new(user_agent: &str) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .user_agent(user_agent)
            .build()
            .map_err(|e| format!("http client: {e}"))?;
        Ok(Self { client })
    }

    /// A transport over `client`, set up as the caller likes.
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }
}

impl Transport for ReqwestTransport {
    async fn send(&self, request: Request) -> Result<Response, TransportError> {
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
        };
        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let sent = builder.send();
        let response = match request.timeout {
            // Until the answer starts only: reqwest's own deadline would
            // also cut the streamed body.
            Some(timeout) => tokio::time::timeout(timeout, sent)
                .await
                .map_err(|_| TransportError::Timeout)?,
            None => sent.await,
        }
        .map_err(failed)?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect();
        let body = response.bytes_stream().map(|chunk| chunk.map_err(failed));
        Ok(Response {
            status,
            headers,
            body: Box::pin(body),
        })
    }
}

fn failed(error: reqwest::Error) -> TransportError {
    if error.is_timeout() {
        TransportError::Timeout
    } else {
        TransportError::Unreachable(error.to_string())
    }
}
