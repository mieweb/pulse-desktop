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
/// Pair from invitation.txt, create approve for Mac approval, and create restart
/// to test a port change without a new QR. Forget the Mac or create done to stop.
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
    let mut session = listen(net.clone(), capture.clone()).await.unwrap();
    let mut advertisement = None;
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
        if dir.join("restart").is_file() {
            std::fs::remove_file(dir.join("restart")).unwrap();
            let previous = session;
            previous.close().await;
            drop(advertisement.take());
            // Occupy the old address so recovery must use the remembered pin
            // and Bonjour. No camera, microphone or production Keychain is used.
            let old = tokio::net::TcpListener::bind((net.address, previous.port))
                .await
                .ok();
            session = resume_for_test(&previous, net.clone(), capture.clone())
                .await
                .unwrap();
            assert_ne!(session.port, previous.port);
            assert_eq!(session.pin, previous.pin);
            assert!(session.uri.is_empty());
            assert_eq!(session.status().await.phase, "waiting");
            drop(old);
            advertisement =
                Some(super::bonjour::advertise(&net.name, session.port, &session.pin).unwrap());
            std::fs::write(dir.join("restored"), b"").unwrap();
        }
        if session.status().await.phase == "paired" && dir.join("restored").exists() {
            std::fs::write(dir.join("reconnected"), b"").unwrap();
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

#[test]
fn reconnect_sticks_to_the_approved_interface() {
    let saved = super::trust::Saved {
        interface: "en0".into(),
        address: "192.168.1.14".parse().unwrap(),
        port: 40205,
        enabled: true,
    };
    let net = |name: &str, address: &str| Network {
        name: name.to_string(),
        address: address.parse().unwrap(),
        mask: "255.255.255.0".parse().unwrap(),
    };
    let other = net("en1", "192.168.1.14");
    assert!(super::previous_network(&saved, vec![other.clone()]).is_err());
    let moved = net("en0", "192.168.1.26");
    assert_eq!(
        super::previous_network(&saved, vec![other, moved.clone()]).unwrap(),
        moved
    );
    let original = net("en0", "192.168.1.14");
    assert_eq!(
        super::previous_network(&saved, vec![moved, original.clone()]).unwrap(),
        original
    );
}
