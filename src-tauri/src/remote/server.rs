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
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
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
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
const MAX_TAKES: usize = 256;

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
        let physical = interface
            .name
            .strip_prefix("en")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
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
    fn finish(self: Box<Self>) -> Result<PathBuf, String>;
}
pub type Start = Arc<dyn Fn(Uuid, bool) -> Result<Box<dyn Take>, String> + Send + Sync>;

pub struct Session {
    #[cfg(test)]
    pub uri: String,
    qr: String,
    pub network: Network,
    start: Start,
    inner: Mutex<Inner>,
    closing: watch::Sender<bool>,
}

struct Inner {
    invite: Option<String>,
    expires: Instant,
    pending: Option<(SocketAddr, oneshot::Sender<bool>)>,
    token: Option<String>,
    last_seen: Instant,
    recording: Option<(Uuid, Box<dyn Take>)>,
    ready: Option<(Uuid, PathBuf)>,
    completed: HashSet<Uuid>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: &'static str,
    pub qr: Option<String>,
    pub peer: Option<String>,
    pub message: Option<String>,
}

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub async fn listen(network: Network, start: Start) -> Result<Arc<Session>, String> {
    let listener = TcpListener::bind((network.address, 0))
        .await
        .map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let keypair = rcgen::generate_simple_self_signed(vec![network.address.to_string()])
        .map_err(|e| e.to_string())?;
    let cert = keypair.cert.der().clone();
    let pin = format!("{:x}", Sha256::digest(&cert));
    let config = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert],
            PrivatePkcs8KeyDer::from(keypair.key_pair.serialize_der()).into(),
        )
        .map_err(|e| e.to_string())?;
    let tls = TlsAcceptor::from(Arc::new(config));
    let invite = secret();
    let now = Instant::now();
    let (closing, mut closed) = watch::channel(false);
    let uri = format!(
        "pulsecam://desktop?host={}&port={port}&pin={pin}&invite={invite}",
        network.address
    );
    let qr = QrCode::new(uri.as_bytes())
        .map_err(|e| e.to_string())?
        .render::<svg::Color>()
        .min_dimensions(248, 248)
        .build();
    let session = Arc::new(Session {
        #[cfg(test)]
        uri,
        qr,
        network,
        start,
        closing,
        inner: Mutex::new(Inner {
            invite: Some(invite),
            expires: now + INVITE_LIFETIME,
            pending: None,
            token: None,
            last_seen: now,
            recording: None,
            ready: None,
            completed: HashSet::new(),
            error: None,
        }),
    });
    let routes = Router::new()
        .route("/pair", post(pair))
        .route("/start", post(start_take))
        .route("/stop", post(stop_take))
        .route("/heartbeat", post(heartbeat))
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
                    let Ok((socket, addr)) = incoming else { break };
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
                                _ = tokio::time::timeout(Duration::from_secs(120), &mut conn) => {},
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
            if state.recording.is_some() && state.last_seen.elapsed() >= RECORDING_LEASE {
                if let Err(e) = finish(&mut state).await {
                    state.error = Some(e)
                }
            }
            let expired = state.token.is_none() && Instant::now() >= state.expires;
            if expired || state.last_seen.elapsed() >= IDLE_LIMIT {
                drop(state);
                safety.close().await;
                break;
            }
        }
    });
    Ok(session)
}

impl Session {
    pub fn closed(&self) -> bool {
        *self.closing.borrow()
    }

    pub async fn status(&self) -> Status {
        let state = self.inner.lock().await;
        let phase = if self.closed() {
            "closed"
        } else if state.pending.is_some() {
            "approval"
        } else if state.recording.is_some() {
            "recording"
        } else if state.token.is_some() {
            "paired"
        } else {
            "inviting"
        };
        Status {
            phase,
            qr: (phase == "inviting" && state.invite.is_some()).then(|| self.qr.clone()),
            peer: state
                .pending
                .as_ref()
                .map(|(addr, _)| addr.ip().to_string()),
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
        self.closing.send_replace(true);
        let mut state = self.inner.lock().await;
        state.token = None;
        state.invite = None;
        state.pending.take();
        if state.recording.is_some() {
            if let Err(e) = finish(&mut state).await {
                state.error = Some(e)
            }
        }
    }
}

type ApiResult = Result<Response, (StatusCode, Json<Value>)>;
fn fail(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "error": message.into() })))
}
fn ok() -> ApiResult {
    Ok(Json(json!({"ok": true})).into_response())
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
            || state.invite.as_ref() != Some(&body.invite)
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
    let mut state = session.inner.lock().await;
    if session.closed() {
        return Err(fail(StatusCode::GONE, "Pairing ended"));
    }
    let token = secret();
    state.token = Some(token.clone());
    state.last_seen = Instant::now();
    Ok(Json(json!({"token": token})).into_response())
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
    if session.closed() || state.token.is_none() || state.token.as_deref() != presented {
        return Err(fail(StatusCode::UNAUTHORIZED, "Pair with this Mac again"));
    }
    state.last_seen = Instant::now();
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
    // Once accepted, finish the state transition even if the phone loses its HTTP response.
    tokio::spawn(async move { start_take_inner(session, headers, id).await })
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

async fn start_take_inner(session: Arc<Session>, headers: HeaderMap, id: TakeId) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    let phone_mic = id.phone_mic;
    let id = id.take_id;
    if state
        .recording
        .as_ref()
        .is_some_and(|(active, _)| *active == id)
    {
        return ok();
    }
    if state.recording.is_some()
        || state.ready.is_some()
        || state.completed.contains(&id)
        || state.completed.len() >= MAX_TAKES
    {
        return Err(fail(
            StatusCode::CONFLICT,
            "Finish the previous take or open a new pairing session",
        ));
    }
    let capture = session.start.clone();
    let result = tokio::task::spawn_blocking(move || capture(id, phone_mic))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    match result {
        Ok(recorder) => {
            state.recording = Some((id, recorder));
            state.last_seen = Instant::now();
            state.error = None;
            ok()
        }
        Err(message) => {
            state.error = Some(message.clone());
            Err(fail(StatusCode::CONFLICT, message))
        }
    }
}

async fn finish(state: &mut Inner) -> Result<(), String> {
    if let Some((id, recorder)) = state.recording.take() {
        let path = tokio::task::spawn_blocking(move || recorder.finish())
            .await
            .map_err(|e| e.to_string())??;
        state.ready = Some((id, path));
    }
    Ok(())
}

async fn stop_take(
    State(session): State<Arc<Session>>,
    headers: HeaderMap,
    Json(id): Json<TakeId>,
) -> ApiResult {
    // Once accepted, finish the state transition even if the phone loses its HTTP response.
    tokio::spawn(async move { stop_take_inner(session, headers, id).await })
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

async fn stop_take_inner(session: Arc<Session>, headers: HeaderMap, id: TakeId) -> ApiResult {
    let mut state = authorized(&session, &headers).await?;
    if state
        .ready
        .as_ref()
        .is_some_and(|(take, _)| *take == id.take_id)
        || state.completed.contains(&id.take_id)
    {
        return ok();
    }
    if !state
        .recording
        .as_ref()
        .is_some_and(|(take, _)| *take == id.take_id)
    {
        return Err(fail(StatusCode::CONFLICT, "This take is not recording"));
    }
    finish(&mut state)
        .await
        .map_err(|e| fail(StatusCode::CONFLICT, e))?;
    ok()
}

async fn heartbeat(State(session): State<Arc<Session>>, headers: HeaderMap) -> ApiResult {
    let state = authorized(&session, &headers).await?;
    let ready = state.ready.as_ref().map(|(id, _)| id);
    Ok(Json(json!({"ok": true, "readyTakeId": ready})).into_response())
}

async fn clip(
    State(session): State<Arc<Session>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult {
    let path = {
        let state = authorized(&session, &headers).await?;
        state
            .ready
            .as_ref()
            .filter(|(take, _)| *take == id)
            .map(|(_, p)| p.clone())
            .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Take unavailable"))?
    };
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| fail(StatusCode::NOT_FOUND, "Clip unavailable"))?;
    let length = file
        .metadata()
        .await
        .map_err(|_| fail(StatusCode::NOT_FOUND, "Clip unavailable"))?
        .len();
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
    let mut state = authorized(&session, &headers).await?;
    if state.completed.contains(&id.take_id) {
        return ok();
    }
    if !state
        .ready
        .as_ref()
        .is_some_and(|(take, _)| *take == id.take_id)
    {
        return Err(fail(StatusCode::CONFLICT, "Take unavailable"));
    }
    state.ready = None;
    state.completed.insert(id.take_id);
    ok()
}

async fn disconnect(State(session): State<Arc<Session>>, headers: HeaderMap) -> ApiResult {
    drop(authorized(&session, &headers).await?);
    session.close().await;
    ok()
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Saved;
    impl Take for Saved {
        fn finish(self: Box<Self>) -> Result<PathBuf, String> {
            Ok(PathBuf::from("fixture.mp4"))
        }
    }

    #[tokio::test]
    async fn only_approved_pair_can_make_one_take_and_retries_do_not_recapture() {
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        let now = Instant::now();
        let (closing, _) = watch::channel(false);
        let session = Arc::new(Session {
            uri: String::new(),
            qr: String::new(),
            network: Network {
                name: "en0".into(),
                address: Ipv4Addr::new(10, 1, 1, 2),
                mask: Ipv4Addr::new(255, 255, 255, 0),
            },
            start: Arc::new(move |_, phone_mic| {
                assert!(phone_mic);
                count.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Saved))
            }),
            closing,
            inner: Mutex::new(Inner {
                invite: Some("invitation".into()),
                expires: now + INVITE_LIFETIME,
                pending: None,
                token: None,
                last_seen: now,
                recording: None,
                ready: None,
                completed: HashSet::new(),
                error: None,
            }),
        });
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
        let approval = tokio::spawn(pair(
            State(session.clone()),
            peer,
            Json(Invitation {
                invite: "invitation".into(),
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
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {}", json["token"].as_str().unwrap())
                .parse()
                .unwrap(),
        );
        let replay = pair(
            State(session.clone()),
            peer,
            Json(Invitation {
                invite: "invitation".into(),
            }),
        )
        .await;
        assert_eq!(replay.unwrap_err().0, StatusCode::UNAUTHORIZED);
        start_take_inner(session.clone(), headers.clone(), take())
            .await
            .unwrap();
        start_take_inner(session.clone(), headers.clone(), take())
            .await
            .unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        session.stop_on_mac().await.unwrap();
        let res = heartbeat(State(session.clone()), headers.clone())
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        let status: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status["readyTakeId"], id.to_string());
        stop_take_inner(session.clone(), headers.clone(), take())
            .await
            .unwrap();
        ack(State(session.clone()), headers.clone(), Json(take()))
            .await
            .unwrap();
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
    }
}
