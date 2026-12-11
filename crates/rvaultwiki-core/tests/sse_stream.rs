//! `SyncClient::open_events` against a tiny raw-TCP mock of rVaultSync v0.2.0's
//! `GET /v1/vaults/{id}/events` (and of an old v0.1.0 server without it).

use std::time::Duration;

use rvaultwiki_core::sse::SyncEvent;
use rvaultwiki_core::sync::{EventsError, SyncClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const TOKEN: &str = "test-token-0123456789abcdef";
const VAULT: &str = "11111111-2222-3333-4444-555555555555";

/// Serve one connection: read the request head, hand it to `respond`, which
/// writes whatever it likes. Returns the base URL and the captured request head.
async fn serve_once<F, Fut>(respond: F) -> (String, tokio::task::JoinHandle<String>)
where
    F: FnOnce(tokio::net::TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let h = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        respond(sock).await;
        String::from_utf8_lossy(&head).into_owned()
    });
    (url, h)
}

fn status_only(
    code: &'static str,
) -> impl FnOnce(tokio::net::TcpStream) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
{
    move |mut s| {
        Box::pin(async move {
            let _ = s
                .write_all(
                    format!("HTTP/1.1 {code}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await;
        })
    }
}

#[tokio::test]
async fn streams_ready_and_update_with_split_chunks_and_keepalives() {
    let (url, head) = serve_once(|mut s| async move {
        s.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        // frames deliberately cut mid-line / mid-field across writes
        for part in [
            &b"event: ready\nda"[..],
            &b"ta: {\"seq\":1103}\n\n: keep"[..],
            &b"alive\n\nevent: update\ndata: {\"seq\":1104,"[..],
            &b"\"count\":1}\n\n"[..],
        ] {
            s.write_all(part).await.unwrap();
            s.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        // then close the stream
    })
    .await;
    let client = SyncClient::new(&url, TOKEN).unwrap();
    let mut stream = client
        .open_events(VAULT, Duration::from_secs(5))
        .await
        .expect("stream opens");
    assert_eq!(
        stream.next_event().await.unwrap(),
        Some(SyncEvent::Ready { seq: 1103 })
    );
    assert_eq!(
        stream.next_event().await.unwrap(),
        Some(SyncEvent::Update {
            seq: 1104,
            count: 1
        })
    );
    assert_eq!(stream.next_event().await.unwrap(), None, "server closed");

    let head = head.await.unwrap().to_ascii_lowercase();
    assert!(
        head.starts_with(&format!("get /v1/vaults/{VAULT}/events ")),
        "{head}"
    );
    assert!(head.contains("accept: text/event-stream"), "{head}");
    assert!(
        head.contains(&format!("authorization: bearer {TOKEN}")),
        "{head}"
    );
}

#[tokio::test]
async fn old_server_without_events_is_reported_as_unsupported() {
    for code in ["404 Not Found", "405 Method Not Allowed"] {
        let (url, _h) = serve_once(status_only(code)).await;
        let client = SyncClient::new(&url, TOKEN).unwrap();
        let r = client.open_events(VAULT, Duration::from_secs(5)).await;
        assert!(matches!(r, Err(EventsError::Unsupported)), "{code}");
    }
}

#[tokio::test]
async fn rejected_token_is_reported_as_unauthorized() {
    for code in ["401 Unauthorized", "403 Forbidden"] {
        let (url, _h) = serve_once(status_only(code)).await;
        let client = SyncClient::new(&url, TOKEN).unwrap();
        let r = client.open_events(VAULT, Duration::from_secs(5)).await;
        assert!(matches!(r, Err(EventsError::Unauthorized)), "{code}");
    }
}

#[tokio::test]
async fn server_errors_and_bad_vault_ids_are_other_errors() {
    let (url, _h) = serve_once(status_only("503 Service Unavailable")).await;
    let client = SyncClient::new(&url, TOKEN).unwrap();
    let r = client.open_events(VAULT, Duration::from_secs(5)).await;
    assert!(matches!(r, Err(EventsError::Other(_))));
    let r = client.open_events("../etc", Duration::from_secs(5)).await;
    assert!(matches!(r, Err(EventsError::Other(_))));
}

#[tokio::test]
async fn silent_connection_hits_the_idle_timeout() {
    let (url, _h) = serve_once(|mut s| async move {
        s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await; // no keepalives at all
    })
    .await;
    let client = SyncClient::new(&url, TOKEN).unwrap();
    let mut stream = client
        .open_events(VAULT, Duration::from_millis(300))
        .await
        .unwrap();
    let started = std::time::Instant::now();
    assert!(
        stream.next_event().await.is_err(),
        "idle read must time out"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}
