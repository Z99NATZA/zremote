//! LAN discovery on this machine: a host answers queries for its own ID only.

use std::time::Duration;

use zremote_net::discovery;

#[tokio::test(flavor = "multi_thread")]
async fn finds_only_the_asked_id() {
    let sock = discovery::bind(0).await.unwrap();
    let port = sock.local_addr().unwrap().port();
    tokio::spawn(discovery::respond(sock, || (123_456_789, 4242)));

    let found = discovery::find(&[123_456_789], port, Duration::from_secs(2), true).await;
    let addrs = &found[&123_456_789];
    assert_eq!(addrs[0].port(), 4242);
    assert!(addrs[0].ip().is_loopback(), "{addrs:?}");

    let none = discovery::find(&[111_111_111], port, Duration::from_millis(400), true).await;
    assert!(none.is_empty());
}
