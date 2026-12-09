//! Server + host + client on localhost: connect by ID, directly and through the relay,
//! with the real PIN handshake on top.

use std::time::Duration;

use tokio::sync::mpsc;
use zremote_net::rendezvous::{self, Identity, ServerAddrs};
use zremote_net::{AuthLimiter, ClientAuth, Me, NoTrust, client_handshake, host_handshake};

async fn start_server() -> ServerAddrs {
    let r = zremote_server::start(zremote_server::Config {
        signal: "127.0.0.1:0".parse().unwrap(),
        relay: "127.0.0.1:0".parse().unwrap(),
    })
    .await
    .unwrap();
    ServerAddrs {
        signal: r.signal,
        relay: r.relay,
    }
}

/// Registers, then answers every incoming session with the PIN handshake.
fn spawn_host(server: ServerAddrs, pin: &'static str) -> tokio::sync::oneshot::Receiver<u64> {
    let (id_tx, id_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (in_tx, mut in_rx) = mpsc::channel(4);
        let mut identity = Identity::random();
        let me = std::sync::Arc::new(identity.clone());
        let id_tx = std::sync::Mutex::new(Some(id_tx));
        tokio::spawn(async move {
            let _ = rendezvous::host_link(
                server,
                &mut identity,
                |id| {
                    if let Some(tx) = id_tx.lock().unwrap().take() {
                        let _ = tx.send(id);
                    }
                },
                in_tx,
            )
            .await;
        });
        let limiter = std::sync::Arc::new(AuthLimiter::new());
        while let Some(session) = in_rx.recv().await {
            let (limiter, me) = (limiter.clone(), me.clone());
            tokio::spawn(async move {
                let conn = rendezvous::host_accept(server, session)
                    .await
                    .expect("host accept");
                let me = Me {
                    name: "host",
                    identity: &me,
                    port: 0,
                };
                host_handshake(&conn, me, pin, &NoTrust, &limiter)
                    .await
                    .expect("host handshake");
                conn.closed().await;
            });
        }
    });
    id_rx
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_by_id_direct_and_relayed() {
    let server = start_server().await;
    let id = tokio::time::timeout(Duration::from_secs(5), spawn_host(server, "424242"))
        .await
        .expect("host registered")
        .unwrap();
    assert!((100_000_000..1_000_000_000).contains(&id));

    for try_direct in [true, false] {
        let (_ep, conn, relayed) = tokio::time::timeout(
            Duration::from_secs(20),
            rendezvous::client_connect(server, id, try_direct),
        )
        .await
        .expect("connect timed out")
        .expect("connect");
        assert_eq!(relayed, !try_direct, "path");
        let me = Identity::random();
        let me = Me {
            name: "client",
            identity: &me,
            port: 0,
        };
        let auth = client_handshake(&conn, me, &ClientAuth::Pin("424242".into()), Some(id))
            .await
            .expect("handshake");
        assert_eq!(auth.peer_name, "host");
        conn.close(0u32.into(), b"bye");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn status_reports_online_ids() {
    let server = start_server().await;
    let id = tokio::time::timeout(Duration::from_secs(5), spawn_host(server, "1"))
        .await
        .expect("host registered")
        .unwrap();
    let online = rendezvous::status(server, &[id, 123_456_789])
        .await
        .unwrap();
    assert_eq!(online, vec![id]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_id_is_offline() {
    let server = start_server().await;
    let Err(err) = rendezvous::client_connect(server, 123_456_789, true).await else {
        panic!("connecting to an unknown ID must fail");
    };
    assert!(err.to_string().contains("ไม่ออนไลน์"), "{err}");
}

/// While a host is offline its ID stays reserved: another secret cannot take it.
#[tokio::test(flavor = "multi_thread")]
async fn offline_id_cannot_be_hijacked() {
    use zremote_net::{FramedRecv, FramedSend, client_endpoint, connect};
    use zremote_proto::signal::{FromServer, ToServer};

    let server = start_server().await;
    let register = |secret: [u8; 32]| async move {
        let ep = client_endpoint().unwrap();
        let conn = connect(&ep, server.signal).await.unwrap();
        let (s, r) = conn.open_bi().await.unwrap();
        let (mut tx, mut rx) = (
            FramedSend::<ToServer>::new(s),
            FramedRecv::<FromServer>::new(r),
        );
        tx.send(&ToServer::Register {
            id: 555_555_555,
            secret,
        })
        .await
        .unwrap();
        let reply = rx.recv().await.unwrap();
        (reply, ep, conn)
    };
    let (first, _ep, owner) = register([1; 32]).await;
    assert_eq!(first, FromServer::Registered { id: 555_555_555 });
    owner.close(0u32.into(), b"going offline");
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (attacker, ..) = register([2; 32]).await;
    assert_eq!(attacker, FromServer::IdTaken);
    let (back, ..) = register([1; 32]).await;
    assert_eq!(back, FromServer::Registered { id: 555_555_555 });
}
