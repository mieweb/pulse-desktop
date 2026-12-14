use super::server::*;
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

struct Fixture(PathBuf);
impl Take for Fixture {
    fn finish(self: Box<Self>) -> Result<PathBuf, String> {
        Ok(self.0)
    }
}

/// Exercise the actual TLS listener, approval, take lifecycle and streaming using synthetic media.
/// PULSE_REMOTE_TEST_DIR must be a private, freshly-created directory containing fixture.mp4.
/// Pair from invitation.txt, create an approve file for desktop approval, then disconnect or create done.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a private test directory, a generated MP4 and a LAN client"]
async fn synthetic_phone_session() {
    let dir =
        PathBuf::from(std::env::var_os("PULSE_REMOTE_TEST_DIR").expect("PULSE_REMOTE_TEST_DIR"));
    use std::os::unix::fs::PermissionsExt;
    assert!(dir.is_absolute() && dir.metadata().unwrap().permissions().mode() & 0o077 == 0);
    let fixture = dir.join("fixture.mp4").canonicalize().unwrap();
    let address = std::env::var("PULSE_REMOTE_TEST_ADDRESS").ok();
    let net = networks()
        .unwrap()
        .into_iter()
        .find(|n| {
            address
                .as_ref()
                .is_none_or(|ip| ip == &n.address.to_string())
        })
        .unwrap();
    let capture: Start = Arc::new(move |_, _| Ok(Box::new(Fixture(fixture.clone()))));
    let session = listen(net, capture).await.unwrap();
    std::fs::write(dir.join("invitation.txt"), &session.uri).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    while !session.closed() && !dir.join("done").exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Fixture session exceeded four minutes"
        );
        if session.status().await.phase == "approval" && dir.join("approve").exists() {
            session.approve().await.unwrap();
        }
        if dir.join("stop-take").is_file() {
            std::fs::remove_file(dir.join("stop-take")).unwrap();
            session.stop_on_mac().await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    session.close().await;
}

#[test]
fn remote_accepts_only_selected_private_subnet() {
    let net = Network {
        name: "en0".into(),
        address: "192.168.24.10".parse().unwrap(),
        mask: "255.255.255.0".parse().unwrap(),
    };
    for (peer, expected) in [
        ("192.168.24.2:61553", true),
        ("192.168.25.2:61553", false),
        ("127.0.0.1:61553", false),
        ("203.0.113.7:61553", false),
        ("[::1]:61553", false),
    ] {
        assert_eq!(net.accepts(peer.parse::<SocketAddr>().unwrap()), expected);
    }
}
