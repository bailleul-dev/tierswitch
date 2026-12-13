//! The scenarios of the transport conformance suite, against a local
//! server each starts.

use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use tierswitch_core::application::{Method, Request, Transport, TransportError};

/// Starts the local server; its base address.
async fn server() -> String {
    let app = Router::new()
        .route(
            "/hello",
            get(|| async {
                (
                    StatusCode::OK,
                    [("x-provider", "local"), ("content-type", "text/plain")],
                    "hello",
                )
            }),
        )
        .route(
            "/echo",
            post(|headers: HeaderMap, body: Bytes| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                let kind = headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                (
                    StatusCode::CREATED,
                    [("x-auth", auth), ("x-content-type", kind)],
                    body,
                )
            }),
        )
        .route(
            "/broken",
            get(|| async { (StatusCode::TOO_MANY_REQUESTS, "slow down") }),
        )
        .route(
            "/stream",
            get(|| async {
                let chunks = ["data: 1\n\n", "data: 2\n\n", "data: [DONE]\n\n"];
                let stream = futures_util::stream::iter(
                    chunks.map(|c| Ok::<_, std::io::Error>(Bytes::from_static(c.as_bytes()))),
                );
                (
                    [("content-type", "text/event-stream")],
                    Body::from_stream(stream),
                )
                    .into_response()
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                "late"
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a local port");
    let address = listener.local_addr().expect("its address");
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{address}")
}

fn request(method: Method, url: String) -> Request {
    Request {
        method,
        url,
        headers: Vec::new(),
        body: None,
        timeout: Some(Duration::from_secs(10)),
    }
}

/// A success comes back with its status, its headers and its body.
pub async fn a_response_comes_with_its_status_headers_and_body(transport: impl Transport) {
    let base = server().await;
    let response = transport
        .send(request(Method::Get, format!("{base}/hello")))
        .await
        .expect("a response");
    assert_eq!(response.status, 200);
    assert!(response.is_success());
    assert_eq!(response.header("X-Provider"), Some("local"));
    assert_eq!(response.text().await.expect("its body"), "hello");
}

/// The method, headers and JSON body reach the provider as sent.
pub async fn the_request_reaches_the_provider_as_sent(transport: impl Transport) {
    let base = server().await;
    let mut sent = request(Method::Post, format!("{base}/echo"));
    sent.headers
        .push(("Authorization".into(), "Bearer secret-key".into()));
    sent.body = Some(br#"{"model":"m"}"#.to_vec());
    let response = transport.send(sent).await.expect("a response");
    assert_eq!(response.status, 201);
    assert_eq!(response.header("x-auth"), Some("Bearer secret-key"));
    assert_eq!(response.header("x-content-type"), Some("application/json"));
    assert_eq!(response.text().await.expect("its body"), r#"{"model":"m"}"#);
}

/// A refusal is a response, with what the provider said.
pub async fn an_http_error_is_a_response_not_an_error(transport: impl Transport) {
    let base = server().await;
    let response = transport
        .send(request(Method::Get, format!("{base}/broken")))
        .await
        .expect("a response, not an error");
    assert_eq!(response.status, 429);
    assert!(!response.is_success());
    assert_eq!(response.text().await.expect("its body"), "slow down");
}

/// A streamed body comes whole, in order, with its type.
pub async fn a_body_comes_as_it_is_streamed(transport: impl Transport) {
    let base = server().await;
    let response = transport
        .send(request(Method::Get, format!("{base}/stream")))
        .await
        .expect("a response");
    assert_eq!(response.header("content-type"), Some("text/event-stream"));
    assert_eq!(
        response.text().await.expect("its body"),
        "data: 1\n\ndata: 2\n\ndata: [DONE]\n\n"
    );
}

/// Nothing listening: unreachable.
pub async fn a_closed_port_is_unreachable(transport: impl Transport) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a local port");
    let address = listener.local_addr().expect("its address");
    drop(listener);
    let outcome = transport
        .send(request(Method::Get, format!("http://{address}/hello")))
        .await;
    assert!(
        matches!(outcome, Err(TransportError::Unreachable(_))),
        "{outcome:?}"
    );
}

/// Longer than its timeout: timed out.
pub async fn a_slow_provider_times_out(transport: impl Transport) {
    let base = server().await;
    let mut slow = request(Method::Get, format!("{base}/slow"));
    slow.timeout = Some(Duration::from_millis(200));
    let outcome = transport.send(slow).await;
    assert!(
        matches!(outcome, Err(TransportError::Timeout)),
        "{outcome:?}"
    );
}
