//! Host and client on localhost: handshake, wrong PIN, rate limit, input + video streams.

use std::net::SocketAddr;

use zremote_net::{
    AuthLimiter, FramedRecv, FramedSend, NetError, VideoRecv, VideoSend, client_endpoint,
    client_handshake, connect, host_handshake, server_endpoint,
};
use zremote_proto::message::AuthError;
use zremote_proto::{InputEvent, KeyCode, VideoHeader};

fn localhost() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn full_session_over_quic() {
    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();

    let host = tokio::spawn(async move {
        let limiter = AuthLimiter::new();
        let conn = server.accept().await.unwrap().await.unwrap();
        let auth = host_handshake(&conn, "123456", "host-pc", &limiter)
            .await
            .unwrap();
        assert_eq!(auth.peer_name, "client-pc");

        let mut input = FramedRecv::<InputEvent>::new(conn.accept_uni().await.unwrap());
        let mut video = VideoSend::new(conn.open_uni().await.unwrap());
        let ev = input.recv().await.unwrap();
        assert_eq!(
            ev,
            InputEvent::Key {
                code: KeyCode::A,
                pressed: true
            }
        );

        let header = VideoHeader {
            seq: 1,
            capture_us: 10,
            encoded_us: 20,
            width: 64,
            height: 32,
            keyframe: true,
        };
        video.send(&header, &[7u8; 300_000]).await.unwrap();
        conn.closed().await;
    });

    let ep = client_endpoint().unwrap();
    let conn = connect(&ep, addr).await.unwrap();
    let auth = client_handshake(&conn, "123456", "client-pc")
        .await
        .unwrap();
    assert_eq!(auth.peer_name, "host-pc");

    let mut input = FramedSend::<InputEvent>::new(conn.open_uni().await.unwrap());
    input
        .send(&InputEvent::Key {
            code: KeyCode::A,
            pressed: true,
        })
        .await
        .unwrap();

    let mut video = VideoRecv::new(conn.accept_uni().await.unwrap());
    let mut payload = Vec::new();
    let h = video.recv(&mut payload).await.unwrap();
    assert_eq!(h.seq, 1);
    assert_eq!(payload.len(), 300_000);
    conn.close(0u32.into(), b"done");
    host.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_pin_is_rejected_then_rate_limited() {
    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();
    let host = tokio::spawn(async move {
        let limiter = AuthLimiter::new();
        let mut results = Vec::new();
        for _ in 0..5 {
            let conn = server.accept().await.unwrap().await.unwrap();
            results.push(
                host_handshake(&conn, "111111", "host", &limiter)
                    .await
                    .is_ok(),
            );
        }
        results
    });

    let ep = client_endpoint().unwrap();
    let mut errors = Vec::new();
    for _ in 0..5 {
        let conn = connect(&ep, addr).await.unwrap();
        match client_handshake(&conn, "999999", "client").await {
            Err(NetError::Auth(e)) => errors.push(e),
            other => panic!("expected auth error, got {:?}", other.map(|_| ())),
        }
    }
    assert_eq!(&errors[..3], &[AuthError::WrongPassword; 3]);
    assert_eq!(
        errors[3],
        AuthError::WrongPassword,
        "4th attempt is still checked, then locks"
    );
    assert!(
        matches!(errors[4], AuthError::RateLimited { .. }),
        "{:?}",
        errors[4]
    );
    assert_eq!(host.await.unwrap(), vec![false; 5]);
}

/// A fake host that sends a malformed SPAKE message must not pass the client's host check.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_spake_from_host_is_rejected() {
    use hmac::{Hmac, Mac};
    use zremote_net::{FramedRecv, FramedSend};
    use zremote_proto::{Control, PROTOCOL_VERSION};

    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();
    tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        let (s, r) = conn.accept_bi().await.unwrap();
        let (mut tx, mut rx) = (FramedSend::<Control>::new(s), FramedRecv::<Control>::new(r));
        let _hello = rx.recv().await;
        tx.send(&Control::Hello {
            version: PROTOCOL_VERSION,
            peer_name: "fake".into(),
        })
        .await
        .unwrap();
        let _spake = rx.recv().await;
        tx.send(&Control::AuthStep(vec![])).await.unwrap(); // malformed
        let _mac = rx.recv().await;
        // Forge the host MAC with an empty key.
        let mut exp = [0u8; 32];
        conn.export_keying_material(&mut exp, b"EXPORTER-zremote-auth", b"")
            .unwrap();
        let mut m = <Hmac<sha2::Sha256>>::new_from_slice(b"").unwrap();
        m.update(b"host");
        m.update(&exp);
        let _ = tx
            .send(&Control::AuthStep(m.finalize().into_bytes().to_vec()))
            .await;
        let _ = tx.send(&Control::AuthResult(Ok(()))).await;
        conn.closed().await;
    });

    let ep = client_endpoint().unwrap();
    let conn = connect(&ep, addr).await.unwrap();
    match client_handshake(&conn, "123456", "client").await {
        Err(NetError::HostNotAuthentic) => {}
        other => panic!("expected HostNotAuthentic, got {:?}", other.map(|_| ())),
    }
}
