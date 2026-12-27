//! The webview can confirm a displayed code, but cannot issue remote credentials.
//! Only the bundled DeviceLinks process, over its private pipe, can open a lease.
pub(crate) mod storage;

use crate::remote;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{process::Stdio, sync::Mutex, time::Duration};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, Command},
    sync::mpsc,
};

const OFFLINE: &str = "My Devices stopped. Reopen Pulse Desktop to reconnect.";
static SERVICE: Mutex<Option<mpsc::Sender<Action>>> = Mutex::new(None);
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
        .try_send(action)
        .map_err(|_| "My Devices is busy. Try again.".into())
}

pub fn start(app: AppHandle) {
    let (tx, rx) = mpsc::channel(16);
    SERVICE.lock().unwrap().replace(tx);
    tauri::async_runtime::spawn(async move {
        let result = serve(app, rx).await;
        remote::close_linked(None, false).await;
        if let Err(error) = result {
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
}

pub fn stop() {
    // Closes the receiver after all previously enqueued permission changes.
    SERVICE.lock().unwrap().take();
}

async fn send(input: &mut ChildStdin, frame: Value) -> Result<(), String> {
    let mut bytes = frame.to_string().into_bytes();
    bytes.push(b'\n');
    input.write_all(&bytes).await.map_err(|_| OFFLINE.into())
}

async fn serve(app: AppHandle, mut commands: mpsc::Receiver<Action>) -> Result<(), String> {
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
    let (_lock, key) = storage::initialize(&root)?;
    let mut child = Command::new(resources.join("node.exe"))
        .arg(resources.join("devices.cjs"))
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .env_clear()
        .env("SystemRoot", std::env::var_os("SystemRoot").ok_or(OFFLINE)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Unable to start My Devices. Check the Pulse Desktop installation.")?;
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut networks = remote::remote_networks().unwrap_or_default();
    send(
        &mut input,
        json!({"root":root, "key":key, "networks":networks}),
    )
    .await?;
    let mut refresh = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            line = output.next_line() => {
                let line = line.map_err(|_| OFFLINE)?.ok_or(OFFLINE)?;
                match serde_json::from_str::<Message>(&line).map_err(|_| OFFLINE)? {
                    Message::DeviceState(snapshot) => { LATEST.lock().unwrap().replace(snapshot); }
                    Message::DeviceRemote(Control::Open { link, request, interface }) => {
                        let mut reply = json!({"op":"deviceRemoteReply", "link":link, "request":request});
                        match remote::open_linked(app.clone(), link, Some(&interface)).await {
                            Ok(grant) => reply["grant"] = json!(grant),
                            Err(error) => reply["error"] = error.into(),
                        }
                        send(&mut input, reply).await?;
                    }
                    Message::DeviceRemote(Control::Close { link }) => remote::close_linked(Some(link), false).await,
                    Message::DeviceRemote(Control::Forget { link }) => remote::close_linked(Some(link), true).await,
                }
            }
            action = commands.recv() => match action {
                Some(action) => send(&mut input, json!(action)).await?,
                None => {
                    drop(input);
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    return Ok(());
                }
            },
            _ = refresh.tick() => {
                let current = remote::remote_networks().unwrap_or_default();
                if current != networks {
                    networks = current;
                    send(&mut input, json!({"op":"networks", "networks":networks})).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
