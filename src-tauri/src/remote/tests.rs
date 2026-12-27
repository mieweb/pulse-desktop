use super::server::*;
use screen_capture::AudioSource;
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

#[test]
fn personal_link_prefers_its_own_lan_over_an_idle_qr_network() {
    let net = |name: &str, address: &str| Network {
        name: name.into(),
        address: address.parse().unwrap(),
        mask: "255.255.255.0".parse().unwrap(),
    };
    let choices = [net("en0", "10.0.0.1"), net("en7", "192.168.1.12")];
    let pick = |interface| super::linked_network(&choices, interface, Some(&choices[0]));
    assert_eq!(pick(Some("en7")), Some(&choices[1]));
    assert_eq!(pick(Some("awdl0")), Some(&choices[0]));
    assert_eq!(pick(None), Some(&choices[0]));
    assert_eq!(super::linked_network(&[], Some("en7"), None), None);
}

struct Fixture(PathBuf, AudioSource);
impl Take for Fixture {
    fn audio_source(&self) -> AudioSource {
        self.1
    }

    fn finish(self: Box<Self>) -> Result<PathBuf, String> {
        Ok(self.0)
    }
}

#[cfg(unix)]
fn synthetic_fixture() -> (PathBuf, Network, Capture) {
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
    let preview = dir.join("preview.jpg");
    let source_file = dir.join("audio-source");
    let audio_source = Arc::new(move || {
        match std::fs::read_to_string(&source_file)
            .unwrap_or_default()
            .trim()
        {
            "system" => AudioSource::System,
            "off" => AudioSource::Off,
            _ => AudioSource::Microphone,
        }
    });
    let take_source = audio_source.clone();
    let capture = Capture {
        start: Arc::new(move |_, phone_mic| {
            let source = if phone_mic {
                AudioSource::Off
            } else {
                take_source()
            };
            Ok(Box::new(Fixture(fixture.clone(), source)))
        }),
        audio_source,
        preview: Arc::new(move || std::fs::read(&preview).map_err(|_| "No preview fixture".into())),
    };
    (dir, net, capture)
}

/// Exercise the actual TLS listener, approval, take lifecycle and streaming using synthetic media.
/// PULSE_REMOTE_TEST_DIR must be a private, fresh directory containing fixture.mp4.
/// Supply preview.jpg for preview requests, or omit it to test the unavailable state.
/// An optional audio-source file controls reported settings (microphone, system or off).
/// The synthetic MP4 is always returned unchanged.
/// Pair from invitation.txt, create approve for Mac approval, and create restart
/// to test a port change without a new QR. Forget the Mac or create done to stop.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a private test directory, a generated MP4 and a LAN client"]
async fn synthetic_phone_session() {
    let (dir, net, capture) = synthetic_fixture();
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
            // close() signals the serving task. Wait for it to drop the listener
            // before occupying the port so resume cannot race us and reuse it.
            let old = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match tokio::net::TcpListener::bind((net.address, previous.port)).await {
                        Ok(listener) => break listener,
                        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        Err(e) => panic!("Cannot reserve previous port: {e}"),
                    }
                }
            })
            .await
            .expect("The previous listener did not stop");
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
fn preview_continues_through_a_pan_but_never_crosses_selections() {
    use crate::state::SelectedFrame;
    use std::cell::Cell;

    let start = SelectedFrame {
        display_id: 1,
        x: 100,
        y: 90,
        width: 360,
        height: 640,
    };
    let moved = SelectedFrame {
        x: 300,
        y: 40,
        ..start
    };
    let during_sample = |next| {
        let selection = Cell::new((5, Some(start)));
        super::portrait_preview(
            || selection.get(),
            |frame| {
                assert_eq!(frame, start);
                selection.set(next);
                Ok(vec![7])
            },
        )
    };
    assert_eq!(during_sample((5, Some(moved))).unwrap(), vec![7]);
    assert!(during_sample((6, Some(start))).is_err());
    assert!(during_sample((5, None)).is_err());
    let other_display = SelectedFrame {
        display_id: 2,
        ..start
    };
    assert!(during_sample((5, Some(other_display))).is_err());
    let resized = SelectedFrame {
        width: 180,
        height: 320,
        ..start
    };
    assert!(during_sample((5, Some(resized))).is_err());
    assert!(super::portrait_preview(|| (6, None), |_| panic!("no frame to sample")).is_err());
}

#[test]
fn only_the_source_category_reaches_the_phone() {
    for (enabled, device, expected) in [
        (false, Some(screen_capture::SYSTEM_AUDIO_ID), "off"),
        (false, None, "off"),
        (true, Some(screen_capture::SYSTEM_AUDIO_ID), "system"),
        (true, None, "microphone"),
        (true, Some("private-device-identifier"), "microphone"),
    ] {
        assert_eq!(
            serde_json::json!(AudioSource::selected(enabled, device)),
            expected
        );
    }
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

/// Use the same private fixture as synthetic_phone_session. After "ready", atomically
/// publish one request.json at a time with op=open/close/forget and a 32-hex link,
/// or op=offline/stop. Read and remove grant.json before the next command. Open
/// returns the real TLS grant. Create "done" to close all listeners. The fixture
/// never touches the production Keychain, screen, microphone or user's projects.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires private synthetic media and a My Devices test client"]
async fn synthetic_linked_session() {
    use super::{trust::Store, Remote};
    use serde_json::{json, Value};
    use std::{collections::HashMap, fs, io::Write, os::unix::fs::OpenOptionsExt};
    let (dir, network, capture) = synthetic_fixture();
    let mut stores = HashMap::<String, Store>::new();
    let mut remote = Remote::default();
    let request = dir.join("request.json");
    let reply = dir.join("grant.json");
    let temp = dir.join("grant.tmp");
    assert!(!reply.exists() && !temp.exists());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    fs::write(dir.join("ready"), b"").unwrap();
    while !dir.join("done").exists() && tokio::time::Instant::now() < deadline {
        if !request.exists() || reply.exists() {
            tokio::time::sleep(Duration::from_millis(40)).await;
            continue;
        }
        let message: Value = serde_json::from_slice(&fs::read(&request).unwrap()).unwrap();
        fs::remove_file(&request).unwrap();
        let op = message["op"].as_str().unwrap();
        let link = message["link"].as_str().unwrap_or("");
        let result: Result<Value, String> = match op {
            "open" => {
                let store = stores
                    .entry(link.to_owned())
                    .or_insert_with(|| Store::linked(link).unwrap());
                remote
                    .grant(network.clone(), capture.clone(), store.clone())
                    .await
                    .map(|grant| json!(grant))
            }
            "stop" => match remote.session() {
                Ok(session) => session.stop_on_mac().await.map(|_| json!({"ok": true})),
                Err(error) => Err(error),
            },
            "close" | "forget" | "offline" => {
                remote.close_linked((op != "offline").then_some(link)).await;
                if op == "forget" {
                    stores.remove(link);
                }
                Ok(json!({"ok": true}))
            }
            _ => Err("Unknown fixture operation".to_owned()),
        };
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .unwrap();
        let response = result.unwrap_or_else(|error| json!({"error": error}));
        output
            .write_all(&serde_json::to_vec(&response).unwrap())
            .unwrap();
        drop(output);
        fs::rename(&temp, &reply).unwrap();
    }
    remote.stop().await;
    if reply.exists() {
        fs::remove_file(reply).unwrap();
    }
}
