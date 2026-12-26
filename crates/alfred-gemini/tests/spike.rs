//! Proof that the socket stack works here: a WebSocket round trip on 127.0.0.1, and a TLS client
//! that fails politely (rustls panics when no crypto provider is installed).
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[tokio::test]
async fn websocket_round_trip_with_a_header() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let got = ws.next().await.unwrap().unwrap();
        ws.send(Message::binary(got.into_data())).await.unwrap(); // Gemini sends JSON as binary frames
    });
    let mut request = format!("ws://{addr}/live").into_client_request().unwrap();
    request.headers_mut().insert("x-goog-api-key", "test".parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    ws.send(Message::text(r#"{"setup":{}}"#)).await.unwrap();
    let reply = ws.next().await.unwrap().unwrap();
    assert!(reply.is_binary());
    assert_eq!(reply.into_text().unwrap().as_str(), r#"{"setup":{}}"#);
    server.await.unwrap();
}

#[tokio::test]
async fn wss_uses_the_ring_provider() {
    alfred_core::net::init_tls();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { drop(listener.accept().await) }); // hangs up at once
    let failed = tokio_tungstenite::connect_async(format!("wss://{addr}/")).await;
    assert!(failed.is_err());
    server.await.unwrap();
}
