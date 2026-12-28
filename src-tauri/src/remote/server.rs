use super::trust::{Ready, Record, Saved, Store};
use axum::{
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use if_addrs::IfAddr;
use qrcode::{render::svg, QrCode};
use screen_capture::AudioSource;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    net::TcpListener,
    sync::{oneshot, watch, Mutex, Semaphore},
};
use tokio_rustls::{
    rustls::{crypto::ring, pki_types::PrivatePkcs8KeyDer, ServerConfig},
    TlsAcceptor,
};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const INVITE_LIFETIME: Duration = Duration::from_secs(120);
const RECORDING_LEASE: Duration = Duration::from_secs(10);
const PHONE_PRESENT: Duration = Duration::from_secs(8);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const RECENT_TAKE_LIMIT: usize = 256;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(300);
const PREVIEW_VISIBLE: Duration = Duration::from_secs(3);
const PREVIEW_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Network {
    pub name: String,
    pub address: Ipv4Addr,
    pub mask: Ipv4Addr,
}

pub fn networks() -> Result<Vec<Network>, String> {
    let mut result = Vec::new();
    for interface in if_addrs::get_if_addrs().map_err(|e| e.to_string())? {
        // Darwin assigns enN names to Wi-Fi/Ethernet. Exclude tunnel, loopback and bridge interfaces.
        #[cfg(target_os = "macos")]
        let physical = interface
            .name
            .strip_prefix("en")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        #[cfg(windows)]
        let physical = interface
            .index
            .is_some_and(crate::windows_devices::physical_lan);
        if let IfAddr::V4(addr) = interface.addr {
            if physical && addr.ip.is_private() && u32::from(addr.netmask) != 0 {
                result.push(Network {
                    name: interface.name,
                    address: addr.ip,
                    mask: addr.netmask,
                });
            }
        }
    }
    result.sort_by_key(|n| n.address);
    Ok(result)
}

impl Network {
    pub(super) fn accepts(&self, peer: SocketAddr) -> bool {
        let std::net::IpAddr::V4(ip) = peer.ip() else {
            return false;
        };
        ip.is_private()
            && (u32::from(ip) & u32::from(self.mask))
                == (u32::from(self.address) & u32::from(self.mask))
    }
}

pub trait Take: Send {
    fn take_completion(&mut self) -> Option<oneshot::Receiver<()>> {
        None
    }

    fn audio_source(&self) -> AudioSource;
    fn finish(self: Box<Self>) -> Result<PathBuf, String>;
}
pub type Start = Arc<dyn Fn(Uuid, bool) -> Result<Box<dyn Take>, String> + Send + Sync>;

#[derive(Clone)]
pub struct Capture {
    pub start: Start,
    pub audio_source: Arc<dyn Fn() -> AudioSource + Send + Sync>,
    pub preview: Arc<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>,
}

pub struct Session {
    #[cfg(test)]
    pub uri: String,
    qr: Option<String>,
    pub port: u16,
    pub pin: String,
    pub network: Network,
    pub(super) link: Option<String>,
    capture: Capture,
    preview_slot: Arc<Mutex<Option<Instant>>>,
    inner: Mutex<Inner>,
    closing: watch::Sender<bool>,
}

struct FailedTake {
    id: Uuid,
    notify_phone: bool,
}

const CAPTURE_FAILED: &str =
    "Desktop recording stopped. Check the selected audio input and display.";

struct Inner {
    invite: Option<String>,
    expires: Instant,
    pending: Option<(SocketAddr, oneshot::Sender<bool>)>,
    store: Store,
    record: Record,
    last_seen: Option<Instant>,
    last_preview: Option<Instant>,
    recording: Option<(Uuid, Box<dyn Take>)>,
    failed: Option<FailedTake>,
    completed: VecDeque<Uuid>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: &'static str,
    pub linked: bool,
    pub qr: Option<String>,
    pub peer: Option<String>,
    pub previewing: bool,
    pub message: Option<String>,
}

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub async fn listen(network: Network, capture: Capture) -> Result<Arc<Session>, String> {
    open(network, capture, Store::default(), Access::Invite).await
}

pub async fn resume(network: Network, capture: Capture) -> Result<Arc<Session>, String> {
    open(network, capture, Store::default(), Access::Resume).await
}

enum Access<'a> {
    Invite,
    Resume,
    Linked(&'a str),
}

// Only the authenticated My Devices channel can request a new credential.
// Never expose this as a separate HTTP route or a webview command.
pub(super) async fn linked(
    network: Network,
    capture: Capture,
    store: Store,
) -> Result<(Arc<Session>, String), String> {
    let token = secret();
    let session = open(network, capture, store, Access::Linked(&token)).await?;
    Ok((session, token))
}

#[cfg(test)]
pub async fn resume_for_test(
    previous: &Session,
    network: Network,
    capture: Capture,
) -> Result<Arc<Session>, String> {
    let store = previous.inner.lock().await.store.clone();
    open(network, capture, store, Access::Resume).await
}

async fn open(
    network: Network,
    capture: Capture,
    store: Store,
    access: Access<'_>,
) -> Result<Arc<Session>, String> {
    let (store, saved) =
        tokio::task::spawn_blocking(move || store.load().map(|saved| (store, saved)))
            .await
            .map_err(|e| e.to_string())??;
    let token = match (access, saved.is_some()) {
        (Access::Resume, false) => return Err("Pair an iPhone first".into()),
        (Access::Invite, true) => {
            return Err("Forget the current iPhone before pairing another one.".into())
        }
        (Access::Linked(token), _) => Some(token),
        _ => None,
    };
    let preferred = saved.as_ref().map_or(0, |r| r.saved.port);
    let listener = match TcpListener::bind((network.address, preferred)).await {
        Err(e) if preferred != 0 && e.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((network.address, 0)).await
        }
        result => result,
    }
    .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let (session, tls) = prepare(network, port, capture, store, saved, token).await?;
    let mut closed = session.closing.subscribe();
    let routes = Router::new()
        .route("/pair", post(pair))
        .route("/start", post(start_take))
        .route("/stop", post(stop_take))
        .route("/heartbeat", post(heartbeat))
        .route("/probe", post(probe))
        .route("/preview", get(preview))
        .route("/ack", post(ack))
        .route("/clips/{id}", get(clip))
        .route("/disconnect", post(disconnect))
        .layer(DefaultBodyLimit::max(2048))
        .with_state(session.clone());
    let serve = session.clone();
    tauri::async_runtime::spawn(async move {
        let slots = Arc::new(Semaphore::new(12));
        loop {
            tokio::select! {
                _ = closed.changed() => break,
                incoming = listener.accept() => {
                    let Ok((socket, addr)) = incoming else {
                        // A dead listener must be reopened with the saved pairing.
                        serve.close().await;
                        break;
                    };
                    if !serve.network.accepts(addr) { continue }
                    let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                    let tls = tls.clone();
                    let service = routes.clone().layer(axum::Extension(ConnectInfo(addr)));
                    let mut revoked = serve.closing.subscribe();
                    tokio::spawn(async move {
                        let _slot = slot;
                        if let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(5), tls.accept(socket)).await {
                            let mut builder = hyper::server::conn::http1::Builder::new();
                            builder.keep_alive(false).max_buf_size(8192);
                            let conn = builder.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
                            tokio::pin!(conn);
                            tokio::select! {
                                _ = tokio::time::timeout(REQUEST_TIMEOUT, &mut conn) => {},
                                _ = revoked.changed() => {
                                    // Let an in-flight disconnect response flush, then end active transfers.
                                    let _ = tokio::time::timeout(Duration::from_millis(100), &mut conn).await;
                                }
                            }
                        }
                    });
                }
            }
        }
    });
    let safety = session.clone();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            interval.tick().await;
            if safety.closed() {
                break;
            }
            if !networks().is_ok_and(|available| available.contains(&safety.network)) {
                safety.close().await;
                break;
            }
            let mut state = safety.inner.lock().await;
            if state.recording.is_some()
                && state
                    .last_seen
                    .is_none_or(|last| last.elapsed() >= RECORDING_LEASE)
            {
                if let Err(e) = finish(&mut state).await {
                    state.error = Some(e)
                }
            }
            if state.record.verifier.is_none() && Instant::now() >= state.expires {
                drop(state);
                safety.close().await;
                break;
            }
            // The legacy listener can resume as soon as this controller leaves.
            // A slow MP4 transfer or import can pause heartbeats before the ACK.
            if safety.link.is_some() && state.can_yield() {
                safety.closing.send_replace(true);
                break;
            }
        }
    });
    Ok(session)
}

// Called after binding. Reopening the listener rotates its generation, but preserves
// the exact TLS certificate pinned by the phone, even when DHCP assigns a new IP.
async fn prepare(
    network: Network,
    port: u16,
    capture: Capture,
    store: Store,
    saved: Option<Record>,
    linked_token: Option<&str>,
) -> Result<(Arc<Session>, TlsAcceptor), String> {
    if store.link.is_some() != linked_token.is_some() {
        return Err("The remote credential does not match this device.".into());
    }
    let endpoint = Saved {
        interface: network.name.clone(),
        address: network.address,
        port,
        enabled: true,
    };
    let previous = saved.as_ref().map(|record| record.generation);
    let mut record = match saved {
        Some(restored) => Record {
            generation: Uuid::new_v4(),
            saved: endpoint,
            ..restored
        },
        None => {
            let keypair = rcgen::generate_simple_self_signed(vec![network.address.to_string()])
                .map_err(|e| e.to_string())?;
            Record {
                generation: Uuid::new_v4(),
                saved: endpoint,
                certificate: keypair.cert.der().to_vec(),
                private_key: keypair.key_pair.serialize_der(),
                verifier: None,
                ready: None,
                acknowledged: None,
            }
        }
    };
    let pin = format!("{:x}", Sha256::digest(&record.certificate));
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![record.certificate.clone().into()],
            PrivatePkcs8KeyDer::from(record.private_key.clone()).into(),
        )
        .map_err(|e| e.to_string())?;
    let tls = TlsAcceptor::from(Arc::new(config));
    // A resumed personal link gets a fresh bearer. Its old bearer can never
    // authorize a later session, including one recovering an unacknowledged MP4.
    if let Some(token) = linked_token {
        record.verifier = Some(Sha256::digest(token.as_bytes()).into());
    }
    let invite = record.verifier.is_none().then(secret);
    let uri = invite.as_ref().map(|invite| {
        format!(
            "pulsecam://desktop?host={}&port={port}&pin={pin}&invite={invite}",
            network.address
        )
    });
    let qr = uri
        .as_ref()
        .map(|uri| {
            QrCode::new(uri.as_bytes())
                .map(|code| code.render::<svg::Color>().min_dimensions(248, 248).build())
                .map_err(|e| e.to_string())
        })
        .transpose()?;
    let (closing, _) = watch::channel(false);
    let mut inner = Inner {
        invite,
        expires: Instant::now() + INVITE_LIFETIME,
        pending: None,
        store,
        completed: record.acknowledged.into_iter().collect(),
        record,
        last_seen: linked_token.map(|_| Instant::now()),
        last_preview: None,
        recording: None,
        failed: None,
        error: None,
    };
    if inner.record.verifier.is_some() {
        inner.persist(previous).await?;
    }
    let session = Arc::new(Session {
        #[cfg(test)]
        uri: uri.unwrap_or_default(),
        qr,
        port,
        pin,
        network,
        link: inner.store.link.clone(),
        capture,
        preview_slot: Arc::new(Mutex::new(None)),
        closing,
        inner: Mutex::new(inner),
    });
    Ok((session, tls))
}

impl Inner {
    async fn persist(&mut self, previous: Option<Uuid>) -> Result<(), String> {
        let store = self.store.clone();
        let record = self.record.clone();
        tokio::task::spawn_blocking(move || store.save(&record, previous))
            .await
            .map_err(|e| e.to_string())?
    }

    fn waiting(&self) -> bool {
        self.record.verifier.is_some()
            && self.recording.is_none()
            && self.last_seen.is_none_or(|t| t.elapsed() >= PHONE_PRESENT)
    }

    fn can_yield(&self) -> bool {
        self.waiting()
            && (self.record.ready.is_none()
                || self
                    .last_seen
                    .is_none_or(|seen| seen.elapsed() >= REQUEST_TIMEOUT))
    }
}

impl Session {
    pub fn closed(&self) -> bool {
        *self.closing.borrow()
    }

    pub fn busy(&self) -> bool {
        !self.closed() && self.inner.try_lock().map_or(true, |state| !state.waiting())
    }

    // Check the lease and retire the old listener under the same lock used to
    // authorize HTTP requests. An arriving shutter cannot slip between them.
    pub(super) async fn yield_to(&self, link: &str) -> Result<(), String> {
        let state = self.inner.lock().await;
        if self.closed() {
            return Ok(());
        }
        let refreshing = self.link.as_deref() == Some(link);
        if state.recording.is_some() || (!refreshing && !state.can_yield()) {
            return Err("Another remote is active. Finish that session first.".into());
        }
        self.closing.send_replace(true);
        Ok(())
    }

    pub async fn status(&self) -> Status {
        let state = self.inner.lock().await;
        let phase = if self.closed() {
            "closed"
        } else if state.pending.is_some() {
            "approval"
        } else if state.recording.is_some() {
            "recording"
        } else if state.waiting() {
            "waiting"
        } else if state.record.verifier.is_some() {
            "paired"
        } else {
            "inviting"
        };
        Status {
            phase,
            linked: self.link.is_some(),
            qr: self
                .qr
                .as_ref()
                .filter(|_| phase == "inviting" && state.invite.is_some())
                .cloned(),
            peer: state
                .pending
                .as_ref()
                .map(|(addr, _)| addr.ip().to_string()),
            previewing: !self.closed()
                && state
                    .last_preview
                    .is_some_and(|t| t.elapsed() < PREVIEW_VISIBLE),
            message: state.error.clone(),
        }
    }

    pub async fn approve(&self) -> Result<(), String> {
        let mut state = self.inner.lock().await;
        let (_, answer) = state.pending.take().ok_or("No iPhone is waiting")?;
        answer
            .send(true)
            .map_err(|_| "Pairing request expired".to_string())
    }

    pub async fn stop_on_mac(&self) -> Result<(), String> {
        let mut state = self.inner.lock().await;
        finish(&mut state).await
    }

    pub async fn close(&self) {
        let mut state = self.inner.lock().await;
        state.invite = None;
        state.pending.take();
        if let Err(e) = finish(&mut state).await {
            state.error = Some(e);
        }
        // Resume must not read the old record until an in-flight take is recoverable.
        self.closing.send_replace(true);
    }
}

type ApiResult = Result<Response, (StatusCode, Json<Value>)>;
fn fail(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": message.into() })))
}
fn ok() -> ApiResult {
    Ok(Json(json!({"ok": true})).into_response())
}

// The HTTP client can leave while the Mac is saving a credential or a take.
// Complete those operations so the next connection observes a consistent result.
async fn complete(
    operation: impl std::future::Future<Output = ApiResult> + Send + 'static,
) -> ApiResult {
    tokio::spawn(operation)
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

#[derive(Deserialize)]
struct Invitation {
    invite: String,
}

async fn pair(
    State(session): State<Arc<Session>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Invitation>,
) -> ApiResult {
    let waiting = {
        let mut state = session.inner.lock().await;
        if session.closed()
            || Instant::now() >= state.expires
            || !state
                .invite
                .as_ref()
                .is_some_and(|invite| bool::from(invite.as_bytes().ct_eq(body.invite.as_bytes())))
        {
            return Err(fail(StatusCode::UNAUTHORIZED, "Request a new pairing code"));
        }
        state.invite.take();
        let (reply, waiting) = oneshot::channel();
        state.pending = Some((addr, reply));
        waiting
    };
    if !matches!(
        tokio::time::timeout(Duration::from_secs(30), waiting).await,
        Ok(Ok(true))
    ) {
        session.close().await;
        return Err(fail(
            StatusCode::FORBIDDEN,
            "Pairing was not approved on the Mac",
        ));
    }
    complete(complete_pairing(session)).await
}

async fn complete_pairing(session: Arc<Session>) -> ApiResult {
    let mut state = session.inner.lock().await;
    if session.closed() {
        return Err(fail(StatusCode::GONE, "Pairing ended"));
    }
    let token = secret();
    state.record.verifier = Some(Sha256::digest(token.as_bytes()).into());
    if let Err(message) = state.persist(None).await {
        state.record.verifier = None;
        state.error = Some(message.clone());
        session.closing.send_replace(true);
        return Err(fail(StatusCode::INTERNAL_SERVER_ERROR, message));
    }
    state.last_seen = Some(Instant::now());
    Ok(Json(json!({"token": token, "version": 1})).into_response())
}

async fn authorized<'a>(
    session: &'a Session,
    headers: &HeaderMap,
) -> Result<tokio::sync::MutexGuard<'a, Inner>, (StatusCode, Json<Value>)> {
    let mut state = session.inner.lock().await;
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    let verified = state
        .record
        .verifier
        .zip(presented)
        .is_some_and(|(verifier, token)| {
            bool::from(verifier.ct_eq(&Sha256::digest(token.as_bytes())[..]))
        });
    if session.closed() || !verified {
        return Err(fail(StatusCode::UNAUTHORIZED, "Pair with this Mac again"));
    }
    if state.recording.is_none() {
        state.last_seen = Some(Instant::now());
    }
    Ok(state)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakeId {
    take_id: Uuid,
    #[serde(default)]
    phone_mic: bool,
}

async fn start_take(
    State(session): State<Arc<Session>>,
    headers: HeaderMap,
    Json(id): Json<TakeId>,
) -> ApiResult {
    complete(start_take_inner(session, headers, id)).await
}

async fn start_take_inner(session: Arc<Session>, headers: HeaderMap, id: TakeId) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    let phone_mic = id.phone_mic;
    let id = id.take_id;
    let started =
        |source: AudioSource| Ok(Json(json!({"ok": true, "audioSource": source})).into_response());
    // A retried Start must describe the active take even if settings have changed.
    if let Some((_, take)) = state.recording.as_ref().filter(|(active, _)| *active == id) {
        return started(take.audio_source());
    }
    if state.failed.as_ref().is_some_and(|failed| failed.id == id) {
        return Err(fail(StatusCode::CONFLICT, CAPTURE_FAILED));
    }
    if state.recording.is_some() || state.record.ready.is_some() || state.completed.contains(&id) {
        return Err(fail(
            StatusCode::CONFLICT,
            "Finish the previous take before starting another",
        ));
    }
    let capture = session.capture.start.clone();
    let result = tokio::task::spawn_blocking(move || capture(id, phone_mic))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    match result {
        Ok(mut recorder) => {
            let source = recorder.audio_source();
            if let Some(ended) = recorder.take_completion() {
                watch_completion(&session, id, ended);
            }
            state.failed = None;
            state.recording = Some((id, recorder));
            state.last_seen = Some(Instant::now());
            state.error = None;
            started(source)
        }
        Err(message) => {
            state.error = Some(message.clone());
            Err(fail(StatusCode::CONFLICT, message))
        }
    }
}

fn watch_completion(session: &Arc<Session>, id: Uuid, ended: oneshot::Receiver<()>) {
    let session = Arc::downgrade(session);
    tokio::spawn(async move {
        // A dropped sender also wakes us if the native thread panicked.
        let _ = ended.await;
        let Some(session) = session.upgrade() else {
            return;
        };
        let mut state = session.inner.lock().await;
        // An ordinary Stop removes the take before joining it. Never finish a
        // newer take when the previous worker's notification arrives late.
        if !state
            .recording
            .as_ref()
            .is_some_and(|(active, _)| *active == id)
        {
            return;
        }
        if let Err(message) = finish(&mut state).await {
            state.error = Some(message);
            if state.record.ready.is_none() {
                state.failed = Some(FailedTake {
                    id,
                    notify_phone: true,
                });
            }
        }
    });
}

async fn finish(state: &mut Inner) -> Result<(), String> {
    if let Some((id, recorder)) = state.recording.take() {
        let ready = tokio::task::spawn_blocking(move || Ready::completed(id, recorder.finish()?))
            .await
            .map_err(|e| e.to_string())??;
        state.record.ready = Some(ready);
        state.persist(Some(state.record.generation)).await?;
    }
    Ok(())
}

async fn stop_take(
    State(session): State<Arc<Session>>,
    headers: HeaderMap,
    Json(id): Json<TakeId>,
) -> ApiResult {
    complete(stop_take_inner(session, headers, id)).await
}

async fn stop_take_inner(session: Arc<Session>, headers: HeaderMap, id: TakeId) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    if let Some(failed) = state
        .failed
        .as_mut()
        .filter(|failed| failed.id == id.take_id)
    {
        failed.notify_phone = false;
        return Err(fail(StatusCode::CONFLICT, CAPTURE_FAILED));
    }
    if state
        .record
        .ready
        .as_ref()
        .is_some_and(|take| take.id == id.take_id)
        || state.completed.contains(&id.take_id)
    {
        return ok();
    }
    if !state
        .recording
        .as_ref()
        .is_some_and(|(take, _)| *take == id.take_id)
    {
        return Err(fail(StatusCode::NOT_FOUND, "This take is not recording"));
    }
    finish(&mut state)
        .await
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    ok()
}

// Transfer recovery may repeat while a Stop request was lost. It must
// not extend a recording lease without the active phone shutter.
async fn probe(State(session): State<Arc<Session>>, headers: HeaderMap) -> ApiResult {
    drop(authorized(&session, &headers).await?);
    ok()
}

async fn heartbeat(State(session): State<Arc<Session>>, headers: HeaderMap) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    state.last_seen = Some(Instant::now());
    // End the phone's shutter once. Keep the desktop error visible until
    // another take starts, without preventing the phone from reconnecting.
    if let Some(failed) = state.failed.as_mut() {
        if std::mem::take(&mut failed.notify_phone) {
            return Err(fail(StatusCode::CONFLICT, CAPTURE_FAILED));
        }
    }
    let ready = state.record.ready.as_ref().map(|take| take.id);
    let source = (session.capture.audio_source)();
    Ok(Json(json!({"ok": true, "readyTakeId": ready, "audioSource": source})).into_response())
}

// Only the paired phone can request a frame. Do not keep a take alive, hold the
// shutter lock while capturing, or queue work behind a slow screenshot.
async fn preview(State(session): State<Arc<Session>>, headers: HeaderMap) -> ApiResult {
    drop(authorized(&session, &headers).await?);
    let busy = || fail(StatusCode::CONFLICT, "The preview is busy");
    let mut slot = session
        .preview_slot
        .clone()
        .try_lock_owned()
        .map_err(|_| busy())?;
    if slot.is_some_and(|t| t.elapsed() < PREVIEW_INTERVAL) {
        return Err(busy());
    }
    *slot = Some(Instant::now());
    let source = session.clone();
    let jpeg = tokio::task::spawn_blocking(move || {
        // Keep the slot until the native call returns, even if the phone cancels.
        let _slot = slot;
        if source.closed() {
            return Err("The remote was closed".to_string());
        }
        (source.capture.preview)()
    })
    .await
    .map_err(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "Preview failed"))?
    .map_err(|error| fail(StatusCode::CONFLICT, error))?;
    if jpeg.is_empty() || jpeg.len() > PREVIEW_LIMIT {
        return Err(fail(StatusCode::CONFLICT, "Preview frame unavailable"));
    }
    let mut state = session.inner.lock().await;
    if session.closed() {
        return Err(fail(StatusCode::GONE, "The remote was closed"));
    }
    state.last_preview = Some(Instant::now());
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        jpeg,
    )
        .into_response())
}

async fn clip(
    State(session): State<Arc<Session>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult {
    let ready = authorized(&session, &headers)
        .await?
        .record
        .ready
        .as_ref()
        .filter(|take| take.id == id)
        .cloned()
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Take unavailable"))?;
    let (file, length) = ready
        .open()
        .await
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Clip unavailable"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "video/mp4".to_string()),
            (header::CONTENT_LENGTH, length.to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from_stream(ReaderStream::new(file)),
    )
        .into_response())
}

async fn ack(
    State(session): State<Arc<Session>>,
    headers: HeaderMap,
    Json(id): Json<TakeId>,
) -> ApiResult {
    complete(ack_inner(session, headers, id)).await
}

async fn ack_inner(session: Arc<Session>, headers: HeaderMap, id: TakeId) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    if state.completed.contains(&id.take_id) {
        return ok();
    }
    if !state
        .record
        .ready
        .as_ref()
        .is_some_and(|take| take.id == id.take_id)
    {
        return Err(fail(StatusCode::NOT_FOUND, "Take unavailable"));
    }
    let previous = state.record.acknowledged.replace(id.take_id);
    let ready = state.record.ready.take();
    let generation = state.record.generation;
    if let Err(error) = state.persist(Some(generation)).await {
        state.record.ready = ready;
        state.record.acknowledged = previous;
        return Err(fail(StatusCode::INTERNAL_SERVER_ERROR, error));
    }
    if state.completed.len() >= RECENT_TAKE_LIMIT {
        state.completed.pop_front();
    }
    state.completed.push_back(id.take_id);
    ok()
}

async fn disconnect(State(session): State<Arc<Session>>, headers: HeaderMap) -> ApiResult {
    complete(disconnect_inner(session, headers)).await
}

async fn disconnect_inner(session: Arc<Session>, headers: HeaderMap) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    if let Err(error) = finish(&mut state).await {
        // A failed capture must not prevent the phone from revoking its access.
        state.error = Some(error);
    }
    let store = state.store.clone();
    let generation = state.record.generation;
    tokio::task::spawn_blocking(move || store.delete(Some(generation)))
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    session.closing.send_replace(true);
    ok()
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use crate::remote::{Listener, Remote};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);
    impl Take for Fixture {
        fn audio_source(&self) -> AudioSource {
            AudioSource::Off
        }

        fn finish(self: Box<Self>) -> Result<PathBuf, String> {
            Ok(self.0)
        }
    }

    fn network() -> Network {
        Network {
            name: "en0".into(),
            address: Ipv4Addr::new(10, 1, 1, 2),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        }
    }

    fn recorder(start: Start) -> Capture {
        Capture {
            start,
            audio_source: Arc::new(|| AudioSource::System),
            preview: Arc::new(|| panic!("Only a preview request can read the screen")),
        }
    }

    fn bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        headers
    }

    async fn approve(session: &Arc<Session>) -> HeaderMap {
        let invitation = session.inner.lock().await.invite.clone().unwrap();
        let peer = ConnectInfo("10.1.1.3:4321".parse().unwrap());
        let invalid = pair(
            State(session.clone()),
            peer,
            Json(Invitation {
                invite: "wrong".into(),
            }),
        )
        .await;
        assert_eq!(invalid.unwrap_err().0, StatusCode::UNAUTHORIZED);
        let store = session.inner.lock().await.store.clone();
        assert!(store.load().unwrap().is_none());
        assert_eq!(session.status().await.phase, "inviting");
        assert!(session.status().await.qr.is_some());
        let approval = tokio::spawn(pair(
            State(session.clone()),
            peer,
            Json(Invitation {
                invite: invitation.clone(),
            }),
        ));
        for _ in 0..100 {
            if session.status().await.phase == "approval" {
                break;
            }
            tokio::task::yield_now().await;
        }
        session.approve().await.unwrap();
        let res = approval.await.unwrap().unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        let headers = bearer(json["token"].as_str().unwrap());
        let replay = pair(
            State(session.clone()),
            peer,
            Json(Invitation {
                invite: invitation.clone(),
            }),
        )
        .await;
        assert_eq!(replay.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(json["version"], 1);
        let bytes = serde_json::to_string(&store.load().unwrap().unwrap()).unwrap();
        assert!(!bytes.contains(json["token"].as_str().unwrap()));
        assert!(!bytes.contains(&invitation));
        assert_eq!(session.status().await.phase, "paired");
        headers
    }

    #[tokio::test]
    async fn worker_failure_clears_the_take_and_notifies_the_phone_once() {
        struct FailedWorker(Option<oneshot::Receiver<()>>);
        impl Take for FailedWorker {
            fn take_completion(&mut self) -> Option<oneshot::Receiver<()>> {
                self.0.take()
            }

            fn audio_source(&self) -> AudioSource {
                AudioSource::Microphone
            }

            fn finish(self: Box<Self>) -> Result<PathBuf, String> {
                Err("Microphone disconnected".into())
            }
        }

        let (notify, ended) = oneshot::channel();
        let pending = std::sync::Mutex::new(Some(ended));
        let capture = recorder(Arc::new(move |_, _| {
            if let Some(ended) = pending.lock().unwrap().take() {
                Ok(Box::new(FailedWorker(Some(ended))))
            } else {
                Ok(Box::new(Fixture(PathBuf::new())))
            }
        }));
        let (session, _) = prepare(network(), 5555, capture, Store::default(), None, None)
            .await
            .unwrap();
        let auth = approve(&session).await;
        let id = Uuid::new_v4();
        let take = |take_id| TakeId {
            take_id,
            phone_mic: false,
        };
        start_take_inner(session.clone(), auth.clone(), take(id))
            .await
            .unwrap();
        assert_eq!(session.status().await.phase, "recording");
        notify.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while session.status().await.phase == "recording" {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(session.status().await.phase, "paired");
        assert!(session.inner.lock().await.record.ready.is_none());
        assert_eq!(
            heartbeat(State(session.clone()), auth.clone())
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        assert!(heartbeat(State(session.clone()), auth.clone())
            .await
            .is_ok());
        assert_eq!(
            session.status().await.message.as_deref(),
            Some("Microphone disconnected")
        );
        assert!(start_take_inner(session.clone(), auth.clone(), take(id))
            .await
            .is_err());
        start_take_inner(session.clone(), auth.clone(), take(Uuid::new_v4()))
            .await
            .unwrap();
        assert_eq!(session.status().await.message, None);
        assert!(heartbeat(State(session.clone()), auth).await.is_ok());
    }

    #[tokio::test]
    async fn linked_access_never_takes_over_a_qr_invitation_or_active_phone() {
        let key = "a".repeat(32);
        let store = Store::default();
        let capture = recorder(Arc::new(|_, _| panic!("No recording was requested")));
        let (qr, _) = prepare(network(), 5555, capture.clone(), store.clone(), None, None)
            .await
            .unwrap();
        assert!(qr.yield_to(&key).await.is_err());
        let phone = approve(&qr).await;
        assert!(!qr.status().await.linked);
        let mut remote = Remote::Live(Listener::new(qr.clone()));
        remote.close_linked(None).await;
        remote.close_linked(Some(&key)).await;
        assert!(remote.session().is_ok());
        assert!(qr.yield_to(&key).await.is_err());
        qr.inner.lock().await.last_seen = Some(Instant::now() - PHONE_PRESENT);
        qr.yield_to(&key).await.unwrap();
        assert!(qr.closed());
        assert_eq!(
            heartbeat(State(qr), phone.clone()).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        let (resumed, _) = prepare(
            network(),
            5556,
            capture,
            store.clone(),
            store.load().unwrap(),
            None,
        )
        .await
        .unwrap();
        heartbeat(State(resumed), phone).await.unwrap();
    }

    #[tokio::test]
    async fn only_the_link_that_recorded_can_recover_a_take_with_a_fresh_grant() {
        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("linked-{id}.mp4"));
        std::fs::write(&path, b"personal take").unwrap();
        let file = path.clone();
        let capture = recorder(Arc::new(move |_, _| Ok(Box::new(Fixture(file.clone())))));
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let store = Store::linked(&a).unwrap();
        let token = secret();
        let (first, _) = prepare(
            network(),
            5555,
            capture.clone(),
            store.clone(),
            None,
            Some(&token),
        )
        .await
        .unwrap();
        let status = first.status().await;
        assert!(status.linked && status.qr.is_none() && first.uri.is_empty());
        assert_eq!(status.phase, "paired");
        assert!(first.approve().await.is_err());
        assert!(first.yield_to(&b).await.is_err());
        assert!(!serde_json::to_string(&status).unwrap().contains(&token));
        assert!(!serde_json::to_string(&store.load().unwrap())
            .unwrap()
            .contains(&token));
        let take = || TakeId {
            take_id: id,
            phone_mic: false,
        };
        start_take_inner(first.clone(), bearer(&token), take())
            .await
            .unwrap();
        assert!(first.yield_to(&a).await.is_err());
        assert!(first.yield_to(&b).await.is_err());
        // A different link dropping cannot interrupt the take. Losing the active
        // channel finishes the take and invalidates its bearer.
        let mut remote = Remote::Live(Listener::new(first.clone()));
        remote.close_linked(Some(&b)).await;
        assert_eq!(first.status().await.phase, "recording");
        remote.close_linked(Some(&a)).await;
        assert!(remote.session().is_err());
        assert_eq!(
            heartbeat(State(first.clone()), bearer(&token))
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        let other_token = secret();
        let (other, _) = prepare(
            network(),
            5556,
            capture.clone(),
            Store::linked(&b).unwrap(),
            None,
            Some(&other_token),
        )
        .await
        .unwrap();
        assert_eq!(
            clip(State(other.clone()), bearer(&other_token), Path(id))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        other.close().await;

        let fresh = secret();
        let (retry, _) = prepare(
            network(),
            5557,
            capture,
            store.clone(),
            store.load().unwrap(),
            Some(&fresh),
        )
        .await
        .unwrap();
        assert_eq!(first.pin, retry.pin);
        assert_ne!(other.pin, retry.pin);
        for stale in [&other_token, &token] {
            assert_eq!(
                clip(State(retry.clone()), bearer(stale), Path(id))
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::UNAUTHORIZED
            );
        }
        let response = clip(State(retry.clone()), bearer(&fresh), Path(id))
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&bytes[..], b"personal take");
        retry.inner.lock().await.last_seen = Some(Instant::now() - PHONE_PRESENT);
        assert!(retry.yield_to(&b).await.is_err());
        ack_inner(retry.clone(), bearer(&fresh), take())
            .await
            .unwrap();
        assert!(store.load().unwrap().unwrap().ready.is_none());
        retry.yield_to(&a).await.unwrap();
        assert!(retry.closed());
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn saved_pair_reconnects_without_invite_and_can_be_revoked() {
        let store = Store::default();
        let start: Start = Arc::new(|_, _| panic!("A heartbeat must not operate the recorder"));
        let (initial, _) = prepare(
            network(),
            5555,
            recorder(start.clone()),
            store.clone(),
            None,
            None,
        )
        .await
        .unwrap();
        let headers = approve(&initial).await;
        let initial_generation = store.load().unwrap().unwrap().generation;
        let invitation = initial.uri.clone();
        initial.close().await;
        store.pause().unwrap();
        assert!(!store.load().unwrap().unwrap().saved.enabled);
        let mut changed = network();
        changed.address = Ipv4Addr::new(10, 1, 1, 7);
        let (current, _) = prepare(
            changed,
            5556,
            recorder(start),
            store.clone(),
            store.load().unwrap(),
            None,
        )
        .await
        .unwrap();
        assert!(current.uri.is_empty() && !invitation.is_empty());
        assert_eq!(initial.pin, current.pin);
        assert!(current.status().await.qr.is_none());
        assert_eq!(current.status().await.phase, "waiting");
        assert!(!current.busy());
        assert!(store.delete(Some(initial_generation)).is_err());
        let saved = store.load().unwrap().unwrap().saved;
        assert!(saved.enabled);
        assert_eq!(saved.port, 5556);
        assert_eq!(saved.address, current.network.address);
        let mut wrong = HeaderMap::new();
        wrong.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", secret()).parse().unwrap(),
        );
        assert_eq!(
            heartbeat(State(current.clone()), wrong)
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert!(!current.busy());
        heartbeat(State(current.clone()), headers.clone())
            .await
            .unwrap();
        assert!(current.busy());
        current.inner.lock().await.last_seen = Some(Instant::now() - PHONE_PRESENT);
        assert_eq!(current.status().await.phase, "waiting");
        assert!(!current.busy());
        let missing = || TakeId {
            take_id: Uuid::new_v4(),
            phone_mic: false,
        };
        assert_eq!(
            stop_take_inner(current.clone(), headers.clone(), missing())
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ack(State(current.clone()), headers.clone(), Json(missing()))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        disconnect(State(current.clone()), headers.clone())
            .await
            .unwrap();
        assert!(current.closed());
        assert!(store.load().unwrap().is_none());
        assert_eq!(
            heartbeat(State(current), headers).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn preview_requires_pairing_never_renews_a_take_and_has_no_cache() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let capture = Capture {
            start: Arc::new(|_, _| panic!("Preview must not start a recording")),
            audio_source: Arc::new(|| AudioSource::System),
            preview: Arc::new(move || match count.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => Ok(vec![0xff, 0xd8, 0xff, 0xd9]),
                2 => Ok(vec![0; PREVIEW_LIMIT + 1]),
                _ => Err("No selected frame".into()),
            }),
        };
        let (session, _) = prepare(network(), 5555, capture, Store::default(), None, None)
            .await
            .unwrap();
        let state = State(session.clone());
        assert_eq!(
            preview(state.clone(), HeaderMap::new())
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        let headers = approve(&session).await;
        assert_eq!(
            preview(state.clone(), HeaderMap::new())
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!session.status().await.previewing);

        let response = preview(state.clone(), headers.clone()).await.unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(response.into_body(), PREVIEW_LIMIT)
            .await
            .unwrap();
        assert_eq!(&body[..], &[0xff, 0xd8, 0xff, 0xd9]);
        assert!(session.status().await.previewing);
        *session.preview_slot.lock().await = Some(Instant::now());
        assert_eq!(
            preview(state.clone(), headers.clone()).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let expired = Instant::now() - RECORDING_LEASE;
        {
            let mut inner = session.inner.lock().await;
            inner.recording = Some((Uuid::new_v4(), Box::new(Fixture(PathBuf::new()))));
            inner.last_seen = Some(expired);
        }
        *session.preview_slot.lock().await = None;
        preview(state.clone(), headers.clone()).await.unwrap();
        assert_eq!(session.inner.lock().await.last_seen, Some(expired));

        // Do not serve the old frame when the next capture overflows or fails.
        session.inner.lock().await.last_preview = Some(Instant::now() - PREVIEW_VISIBLE);
        for _ in 0..2 {
            *session.preview_slot.lock().await = None;
            assert_eq!(
                preview(state.clone(), headers.clone()).await.unwrap_err().0,
                StatusCode::CONFLICT
            );
            assert!(!session.status().await.previewing);
        }
    }

    #[tokio::test]
    async fn slow_preview_does_not_block_the_shutter_or_survive_pause() {
        let started = Arc::new(tokio::sync::Notify::new());
        let signal = started.clone();
        let (release, wait) = std::sync::mpsc::channel();
        let wait = std::sync::Mutex::new(wait);
        let capture = Capture {
            start: Arc::new(|_, _| Err("Shutter reached".into())),
            audio_source: Arc::new(|| AudioSource::System),
            preview: Arc::new(move || {
                signal.notify_one();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
                Ok(vec![1])
            }),
        };
        let (session, _) = prepare(network(), 5555, capture, Store::default(), None, None)
            .await
            .unwrap();
        let headers = approve(&session).await;
        let pending = tokio::spawn(preview(State(session.clone()), headers.clone()));
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        assert_eq!(
            preview(State(session.clone()), headers.clone())
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let id = TakeId {
            take_id: Uuid::new_v4(),
            phone_mic: false,
        };
        let error = start_take_inner(session.clone(), headers, id)
            .await
            .unwrap_err();
        assert_eq!(error.1 .0["error"], "Shutter reached");
        session.close().await;
        release.send(()).unwrap();
        assert_eq!(pending.await.unwrap().unwrap_err().0, StatusCode::GONE);
        assert!(!session.status().await.previewing);
    }

    #[tokio::test]
    async fn only_approved_pair_can_make_one_take_and_retries_do_not_recapture() {
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        let network = network();
        let path = std::env::temp_dir().join(format!("remote-{}.mp4", Uuid::new_v4()));
        std::fs::write(&path, b"synthetic take").unwrap();
        let file = path.clone();
        let start: Start = Arc::new(move |_, phone_mic| {
            assert!(phone_mic);
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Fixture(file.clone())))
        });
        let store = Store::default();
        let (session, _) = prepare(
            network.clone(),
            5555,
            recorder(start.clone()),
            store.clone(),
            None,
            None,
        )
        .await
        .unwrap();
        let id = Uuid::new_v4();
        let take = || TakeId {
            take_id: id,
            phone_mic: true,
        };
        assert_eq!(
            start_take_inner(session.clone(), HeaderMap::new(), take())
                .await
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        let headers = approve(&session).await;
        for _ in 0..2 {
            let res = start_take_inner(session.clone(), headers.clone(), take())
                .await
                .unwrap();
            let bytes = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
            let status: Value = serde_json::from_slice(&bytes).unwrap();
            // The phone supplies narration, so the Mac records video only.
            assert_eq!(status, json!({"ok":true, "audioSource":"off"}));
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        let expired = Instant::now() - RECORDING_LEASE;
        session.inner.lock().await.last_seen = Some(expired);
        probe(State(session.clone()), headers.clone())
            .await
            .unwrap();
        assert_eq!(session.inner.lock().await.last_seen, Some(expired));
        heartbeat(State(session.clone()), headers.clone())
            .await
            .unwrap();
        assert!(session.inner.lock().await.last_seen.unwrap() > expired);
        session.stop_on_mac().await.unwrap();
        let res = heartbeat(State(session.clone()), headers.clone())
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        let status: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status["readyTakeId"], id.to_string());
        // Heartbeat describes the Mac setting for the next recording.
        assert_eq!(status["audioSource"], "system");
        stop_take_inner(session.clone(), headers.clone(), take())
            .await
            .unwrap();
        // A finished take remains downloadable after the listener and process restart.
        let reopen = || {
            prepare(
                network.clone(),
                5555,
                recorder(start.clone()),
                store.clone(),
                store.load().unwrap(),
                None,
            )
        };
        session.close().await;
        let (session, _) = reopen().await.unwrap();
        stop_take_inner(session.clone(), headers.clone(), take())
            .await
            .unwrap();
        let response = clip(State(session.clone()), headers.clone(), Path(id))
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&body[..], b"synthetic take");
        std::fs::remove_file(&path).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/dev/null", &path).unwrap();
        #[cfg(windows)]
        std::fs::write(&path, b"replacement").unwrap();
        assert_eq!(
            clip(State(session.clone()), headers.clone(), Path(id))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        ack(State(session.clone()), headers.clone(), Json(take()))
            .await
            .unwrap();
        // An ACK can be lost, so an already imported take remains idempotently acknowledged.
        session.close().await;
        let (session, _) = reopen().await.unwrap();
        ack(State(session.clone()), headers.clone(), Json(take()))
            .await
            .unwrap();
        assert_eq!(
            start_take_inner(session.clone(), headers.clone(), take())
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        session.close().await;
        assert_eq!(
            heartbeat(State(session), headers).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        std::fs::remove_file(path).unwrap();
    }
}
