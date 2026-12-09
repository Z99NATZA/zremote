//! Host and client on localhost: handshake, wrong PIN, rate limit, input + video streams.

use std::net::SocketAddr;

use std::sync::{Arc, LazyLock, Mutex};

use zremote_net::{
    AuthLimiter, ClientAuth, FramedRecv, FramedSend, Identity, Me, NetError, NoTrust, Trust,
    VideoRecv, VideoSend, client_endpoint, client_handshake, connect, host_handshake,
    server_endpoint,
};
use zremote_proto::message::AuthError;
use zremote_proto::{DeviceInfo, InputEvent, KeyCode, VideoHeader};

fn localhost() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

static HOST_ID: LazyLock<Identity> = LazyLock::new(Identity::random);
static CLIENT_ID: LazyLock<Identity> = LazyLock::new(Identity::random);

fn host_me() -> Me<'static> {
    Me {
        name: "host-pc",
        identity: &HOST_ID,
        port: 21118,
    }
}

fn client_me() -> Me<'static> {
    Me {
        name: "client-pc",
        identity: &CLIENT_ID,
        port: 21118,
    }
}

fn pin(p: &str) -> ClientAuth {
    ClientAuth::Pin(p.into())
}

/// Trusts the keys in its list.
#[derive(Default)]
struct ListTrust(Mutex<Vec<[u8; 32]>>);

impl Trust for ListTrust {
    fn allows(&self, peer: &DeviceInfo) -> bool {
        self.0.lock().unwrap().contains(&peer.key)
    }
    fn remember(&self, peer: &DeviceInfo, _: &str, _: Option<SocketAddr>, grant: bool) {
        if grant {
            self.0.lock().unwrap().push(peer.key);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_session_over_quic() {
    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();

    let host = tokio::spawn(async move {
        let limiter = AuthLimiter::new();
        let conn = server.accept().await.unwrap().await.unwrap();
        let auth = host_handshake(&conn, host_me(), "123456", &NoTrust, &limiter)
            .await
            .unwrap();
        assert_eq!(auth.peer_name, "client-pc");
        assert_eq!(auth.peer, CLIENT_ID.info(21118));
        assert!(auth.by_pin);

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
    let auth = client_handshake(&conn, client_me(), &pin("123456"), Some(HOST_ID.id))
        .await
        .unwrap();
    assert_eq!(auth.peer_name, "host-pc");
    assert_eq!(auth.peer.key, HOST_ID.public_key());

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
                host_handshake(&conn, host_me(), "111111", &NoTrust, &limiter)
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
        match client_handshake(&conn, client_me(), &pin("999999"), None).await {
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
    use zremote_proto::{AuthMode, Control, PROTOCOL_VERSION};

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
            device: HOST_ID.info(21118),
            auth: AuthMode::Pin,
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
    match client_handshake(&conn, client_me(), &pin("123456"), None).await {
        Err(NetError::HostNotAuthentic) => {}
        other => panic!("expected HostNotAuthentic, got {:?}", other.map(|_| ())),
    }
}

/// After a PIN session the host trusts the client's key: next time no PIN is needed. A key
/// the host does not trust gets NotTrusted; a host with another key is the wrong device.
#[tokio::test(flavor = "multi_thread")]
async fn remembered_device_connects_with_key() {
    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();
    let trust = Arc::new(ListTrust::default());
    let host = {
        let trust = trust.clone();
        tokio::spawn(async move {
            let limiter = AuthLimiter::new();
            let mut results = Vec::new();
            for _ in 0..5 {
                let conn = server.accept().await.unwrap().await.unwrap();
                let r = host_handshake(&conn, host_me(), "123456", &*trust, &limiter).await;
                if let Ok(a) = &r {
                    trust.remember(&a.peer, &a.peer_name, None, a.by_pin);
                }
                if r.is_ok() {
                    conn.closed().await;
                }
                results.push(r.map(|a| a.by_pin).map_err(|e| e.to_string()));
            }
            results
        })
    };
    let ep = client_endpoint().unwrap();
    let host_key = ClientAuth::Key(HOST_ID.public_key());

    // 1. Unknown device, key mode: refused.
    let conn = connect(&ep, addr).await.unwrap();
    match client_handshake(&conn, client_me(), &host_key, Some(HOST_ID.id)).await {
        Err(NetError::Auth(AuthError::NotTrusted)) => {}
        other => panic!("expected NotTrusted, got {:?}", other.map(|_| ())),
    }
    // 2. PIN once.
    let conn = connect(&ep, addr).await.unwrap();
    let a = client_handshake(&conn, client_me(), &pin("123456"), Some(HOST_ID.id))
        .await
        .unwrap();
    assert!(a.by_pin);
    conn.close(0u32.into(), b"done");
    // 3. Now the key is enough.
    let conn = connect(&ep, addr).await.unwrap();
    let a = client_handshake(&conn, client_me(), &host_key, Some(HOST_ID.id))
        .await
        .unwrap();
    assert!(!a.by_pin);
    assert_eq!(a.peer.id, HOST_ID.id);
    conn.close(0u32.into(), b"done");
    // 4. Expecting another device at this address: the client stops before proving anything.
    let conn = connect(&ep, addr).await.unwrap();
    let other = Identity::random();
    match client_handshake(
        &conn,
        client_me(),
        &ClientAuth::Key(other.public_key()),
        None,
    )
    .await
    {
        Err(NetError::WrongDevice) => {}
        other => panic!("expected WrongDevice, got {:?}", other.map(|_| ())),
    }
    conn.close(0u32.into(), b"wrong device");
    let conn = connect(&ep, addr).await.unwrap();
    match client_handshake(&conn, client_me(), &host_key, Some(other.id)).await {
        Err(NetError::WrongDevice) => {}
        other => panic!("expected WrongDevice, got {:?}", other.map(|_| ())),
    }
    conn.close(0u32.into(), b"wrong device");
    let results = host.await.unwrap();
    assert_eq!(results[1], Ok(true));
    assert_eq!(results[2], Ok(false));
}

/// Someone who copies a trusted device's public key (it is not secret) still cannot sign.
#[tokio::test(flavor = "multi_thread")]
async fn stolen_public_key_is_not_enough() {
    use zremote_proto::{AuthMode, Control, PROTOCOL_VERSION};

    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();
    let trust = Arc::new(ListTrust::default());
    trust.0.lock().unwrap().push(CLIENT_ID.public_key());
    let host = tokio::spawn(async move {
        let conn = server.accept().await.unwrap().await.unwrap();
        host_handshake(&conn, host_me(), "123456", &*trust, &AuthLimiter::new())
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    });

    let ep = client_endpoint().unwrap();
    let conn = connect(&ep, addr).await.unwrap();
    let (s, r) = conn.open_bi().await.unwrap();
    let (mut tx, mut rx) = (FramedSend::<Control>::new(s), FramedRecv::<Control>::new(r));
    tx.send(&Control::Hello {
        version: PROTOCOL_VERSION,
        peer_name: "impostor".into(),
        device: CLIENT_ID.info(21118),
        auth: AuthMode::Key,
    })
    .await
    .unwrap();
    let _hello = rx.recv().await.unwrap();
    let _host_sig = rx.recv().await.unwrap();
    let forged = Identity::random().sign(b"anything");
    tx.send(&Control::AuthStep(forged)).await.unwrap();
    assert_eq!(
        rx.recv().await.unwrap(),
        Control::AuthResult(Err(AuthError::NotTrusted))
    );
    assert!(host.await.unwrap().is_err());
}

/// PIN guessing locks out guessers, but not a remembered device (it needs no PIN).
#[tokio::test(flavor = "multi_thread")]
async fn lockout_does_not_block_remembered_device() {
    let server = server_endpoint(localhost()).unwrap();
    let addr = server.local_addr().unwrap();
    let trust = Arc::new(ListTrust::default());
    trust.0.lock().unwrap().push(CLIENT_ID.public_key());
    let host = tokio::spawn(async move {
        let limiter = AuthLimiter::new();
        for _ in 0..6 {
            let conn = server.accept().await.unwrap().await.unwrap();
            if host_handshake(&conn, host_me(), "111111", &*trust, &limiter)
                .await
                .is_ok()
            {
                conn.closed().await;
            }
        }
    });
    let ep = client_endpoint().unwrap();
    let mut last = None;
    for _ in 0..5 {
        let conn = connect(&ep, addr).await.unwrap();
        last = client_handshake(&conn, client_me(), &pin("999999"), None)
            .await
            .err()
            .map(|e| e.to_string());
    }
    assert!(
        last.unwrap().contains("RateLimited"),
        "guesser is locked out"
    );
    let conn = connect(&ep, addr).await.unwrap();
    let key = ClientAuth::Key(HOST_ID.public_key());
    client_handshake(&conn, client_me(), &key, Some(HOST_ID.id))
        .await
        .expect("remembered device still gets in");
    conn.close(0u32.into(), b"done");
    host.await.unwrap();
}
