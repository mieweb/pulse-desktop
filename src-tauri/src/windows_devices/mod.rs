//! The webview can confirm a displayed code, but cannot issue remote credentials.
//! Only the bundled DeviceLinks process, over its private pipe, can open a lease.
pub(crate) mod storage;

use crate::remote;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};

const OFFLINE: &str = "My Devices stopped. Reopen Pulse Desktop to reconnect.";
struct Service {
    commands: mpsc::Sender<Action>,
    task: tauri::async_runtime::JoinHandle<()>,
    // Keep the writer lease even if the helper exits before its last revocation is applied.
    lease: Arc<OnceLock<File>>,
}
static SERVICE: Mutex<Option<Service>> = Mutex::new(None);
static LATEST: Mutex<Option<Snapshot>> = Mutex::new(None);

pub fn physical_lan(index: u32) -> bool {
    use windows_sys::Win32::NetworkManagement::{
        IpHelper::{GetIfEntry2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, MIB_IF_ROW2},
        Ndis::IfOperStatusUp,
    };
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: index,
        ..Default::default()
    };
    // SAFETY: GetIfEntry2 fills this initialized row. The low bit in the
    // interface status byte is HardwareInterface. Exclude virtual adapters.
    (unsafe { GetIfEntry2(&mut row) == 0 })
        && row.OperStatus == IfOperStatusUp
        && row.InterfaceAndOperStatusFlags._bitfield & 1 != 0
        && matches!(row.Type, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Peer {
    id: String,
    name: String,
    connected: bool,
    allow_remote: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    devices: Vec<Peer>,
    phase: String,
    name: Option<String>,
    request: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

// No arbitrary service commands or metadata pass between webview and helper.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Action {
    ShowDevice { name: String },
    ConfirmDevice { request: String },
    CancelDevice,
    UnlinkDevice { id: String },
    SetDeviceRemote { id: String, enabled: bool },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Control {
    Open {
        link: String,
        request: String,
        interface: String,
    },
    Close {
        link: String,
    },
    Forget {
        link: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Message {
    DeviceState(Snapshot),
    DeviceRemote(Control),
}

#[tauri::command]
pub fn devices_snapshot() -> Option<Snapshot> {
    LATEST.lock().unwrap().clone()
}

#[tauri::command]
pub fn devices_action(action: Action) -> Result<(), String> {
    SERVICE
        .lock()
        .unwrap()
        .as_ref()
        .ok_or(OFFLINE)?
        .commands
        .try_send(action)
        .map_err(|_| "My Devices is busy. Try again.".into())
}

pub fn start(app: AppHandle) {
    log::info!("My Devices starting");
    let (tx, rx) = mpsc::channel(16);
    let lease = Arc::new(OnceLock::new());
    let worker_lease = lease.clone();
    let task = tauri::async_runtime::spawn(async move {
        let result = serve(app, rx, &worker_lease).await;
        remote::close_linked(None, false).await;
        if let Err(error) = result {
            log::warn!("My Devices offline: {error}");
            LATEST.lock().unwrap().replace(Snapshot {
                devices: vec![],
                phase: "offline".into(),
                name: None,
                request: None,
                code: None,
                error: Some(error),
            });
        }
    });
    SERVICE.lock().unwrap().replace(Service {
        commands: tx,
        task,
        lease,
    });
}

pub async fn stop() {
    let service = SERVICE.lock().unwrap().take();
    let Some(Service {
        commands,
        mut task,
        lease,
    }) = service
    else {
        return;
    };
    // Stop accepting actions before EOF. The receiver still owns every action
    // already acknowledged by devices_action, including a last-click unlink.
    drop(commands);
    let joined = tokio::time::timeout(Duration::from_secs(10), &mut task).await;
    if !matches!(&joined, Ok(Ok(()))) {
        log::warn!("My Devices did not shut down cleanly. Check device permissions on restart.");
        if joined.is_err() {
            task.abort();
            let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
        }
        let _ =
            tokio::time::timeout(Duration::from_secs(2), remote::close_linked(None, false)).await;
    }
    drop(lease);
}

async fn send(input: &mut (impl AsyncWrite + Unpin), frame: Value) -> Result<(), String> {
    let mut bytes = frame.to_string().into_bytes();
    bytes.push(b'\n');
    input.write_all(&bytes).await.map_err(|_| OFFLINE.into())
}

fn launch_helper(resources: &Path) -> Result<Child, String> {
    Command::new(resources.join("node.exe"))
        // Tauri canonicalizes the executable path to Windows verbatim form.
        // Resolve the entry point in the trusted resource directory, independent
        // of the caller's working directory and Node's CLI path normalization.
        .current_dir(resources)
        .arg("devices.cjs")
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .env_clear()
        .env("SystemRoot", std::env::var_os("SystemRoot").ok_or(OFFLINE)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            log::warn!(
                "My Devices launch failed (OS code {:?})",
                error.raw_os_error()
            );
            "Unable to start My Devices. Check the Pulse Desktop installation.".into()
        })
}

async fn serve(
    app: AppHandle,
    commands: mpsc::Receiver<Action>,
    lease: &OnceLock<File>,
) -> Result<(), String> {
    let resources = app
        .path()
        .resource_dir()
        .map_err(|_| OFFLINE)?
        .join("windows-devices");
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| OFFLINE)?
        .join("My Devices");
    let (lock, key) = storage::initialize(&root)?;
    lease.set(lock).map_err(|_| OFFLINE)?;
    let mut child = launch_helper(&resources)?;
    log::info!("My Devices helper started");
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let result = exchange(
        input,
        output,
        commands,
        json!({"root":root,"key":key}),
        |control| handle_control(app.clone(), control),
    )
    .await;
    if result.is_err() {
        let _ = child.kill().await;
        if let Ok(Some(status)) = child.try_wait() {
            log::warn!("My Devices pipe closed (process status {status})");
        }
        return result;
    }
    if child.wait().await.map_err(|_| OFFLINE)?.success() {
        Ok(())
    } else {
        Err(OFFLINE.into())
    }
}

async fn handle_control(app: AppHandle, control: Control) -> Option<Value> {
    match control {
        Control::Open {
            link,
            request,
            interface,
        } => {
            let mut reply = json!({"op":"deviceRemoteReply", "link":link, "request":request});
            match remote::open_linked(app, link, Some(&interface)).await {
                Ok(grant) => reply["grant"] = json!(grant),
                Err(error) => reply["error"] = error.into(),
            }
            return Some(reply);
        }
        Control::Close { link } => remote::close_linked(Some(link), false).await,
        Control::Forget { link } => remote::close_linked(Some(link), true).await,
    }
    None
}

// Read and write concurrently even at shutdown. The helper can produce one or
// more control frames per permission change, including after stdin is closed.
async fn exchange<F: std::future::Future<Output = Option<Value>>>(
    mut writer: impl AsyncWrite + Unpin,
    reader: impl AsyncRead + Unpin,
    mut commands: mpsc::Receiver<Action>,
    mut init: Value,
    mut control: impl FnMut(Control) -> F,
) -> Result<(), String> {
    let mut networks = remote::remote_networks().unwrap_or_default();
    init["networks"] = json!(networks);
    send(&mut writer, init).await?;
    let mut input = Some(writer);
    let mut output = BufReader::new(reader).lines();
    let mut refresh = tokio::time::interval(Duration::from_secs(5));
    let mut ready = false;
    loop {
        tokio::select! {
            line = output.next_line() => {
                let Some(line) = line.map_err(|_| OFFLINE)? else {
                    return if input.is_none() { Ok(()) } else { Err(OFFLINE.into()) };
                };
                match serde_json::from_str::<Message>(&line).map_err(|_| OFFLINE)? {
                    Message::DeviceState(snapshot) => {
                        if !ready && snapshot.error.is_none() {
                            ready = true;
                            log::info!("My Devices ready");
                        }
                        LATEST.lock().unwrap().replace(snapshot);
                    }
                    Message::DeviceRemote(Control::Open { .. }) if commands.is_closed() => continue,
                    Message::DeviceRemote(event) => {
                        if let Some(reply) = control(event).await {
                            if !commands.is_closed() {
                                send(input.as_mut().unwrap(), reply).await?;
                            }
                        }
                    }
                }
            }
            action = commands.recv(), if input.is_some() => match action {
                Some(action) => send(input.as_mut().unwrap(), json!(action)).await?,
                None => { input.take(); }
            },
            _ = refresh.tick(), if !commands.is_closed() => {
                let current = remote::remote_networks().unwrap_or_default();
                if current != networks {
                    networks = current;
                    send(input.as_mut().unwrap(), json!({"op":"networks", "networks":networks})).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn bundled_helper_opens_a_fresh_windows_profile_on_private_pipes() {
        let resources = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/windows-devices")
            .canonicalize()
            .expect("Run node scripts/windows-devices/build.mjs ../pulse before Windows tests");
        let root = std::env::temp_dir().join(format!("Pulse test {}", uuid::Uuid::new_v4()));
        let (lock, key) = storage::initialize(&root).unwrap();
        let mut child = launch_helper(&resources).unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        tokio::time::timeout(Duration::from_secs(15), async {
            send(&mut input, json!({"root":root,"key":key,"networks":[]}))
                .await
                .unwrap();
            let line = output
                .next_line()
                .await
                .unwrap()
                .expect("Missing initial state");
            let Message::DeviceState(snapshot) = serde_json::from_str(&line).unwrap() else {
                panic!("Expected initial state");
            };
            assert!(snapshot.error.is_none() && snapshot.devices.is_empty());
            assert_eq!(snapshot.phase, "idle");
            drop(input);
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .unwrap();
        drop(lock);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn shutdown_flushes_actions_and_processes_final_revocations_without_granting_access() {
        let (tx, rx) = mpsc::channel(2);
        tx.try_send(Action::SetDeviceRemote {
            id: "a".into(),
            enabled: false,
        })
        .unwrap();
        tx.try_send(Action::UnlinkDevice { id: "b".into() })
            .unwrap();
        drop(tx);
        let (write, helper_read) = tokio::io::duplex(4096);
        let (read, mut helper_write) = tokio::io::duplex(4096);
        let mut seen = Vec::new();
        let run = exchange(write, read, rx, json!({}), |control| {
            match control {
                Control::Open { .. } => panic!("must not grant access while quitting"),
                Control::Close { link } => seen.push((link, false)),
                Control::Forget { link } => seen.push((link, true)),
            }
            std::future::ready(None)
        });
        let simulate = async move {
            let mut lines = BufReader::new(helper_read).lines();
            assert!(lines.next_line().await.unwrap().is_some());
            let mut received = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                received.push(serde_json::from_str::<Value>(&line).unwrap());
            }
            assert_eq!(
                received,
                vec![
                    json!({"op":"setDeviceRemote","id":"a","enabled":false}),
                    json!({"op":"unlinkDevice","id":"b"}),
                ]
            );
            // Model slow final replies buffered by the helper until stdin closes.
            for event in [
                json!({"op":"open","link":"a","request":"r","interface":"Wi-Fi"}),
                json!({"op":"close","link":"a"}),
                json!({"op":"forget","link":"b"}),
            ] {
                send(&mut helper_write, json!({"deviceRemote":event}))
                    .await
                    .unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            let (result, _) = tokio::join!(run, simulate);
            result.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(seen, [("a".into(), false), ("b".into(), true)]);
    }

    #[test]
    fn webview_cannot_reply_to_a_private_session() {
        assert!(
            serde_json::from_value::<Action>(json!({"op":"deviceRemoteReply","grant":{}})).is_err()
        );
        assert!(serde_json::from_value::<Action>(
            json!({"op":"confirmDevice","request":"x","grant":{}})
        )
        .is_err());
        let event = json!({"deviceState":{"phase":"idle","devices":[
            {"id":"id","name":"Test","allowRemote":true,"connected":true,"secret":"private"}
        ],"invitation":"private"}});
        let Message::DeviceState(state) = serde_json::from_value(event).unwrap() else {
            panic!()
        };
        assert!(!json!(state).to_string().contains("private"));
    }
}
