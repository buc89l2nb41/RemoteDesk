#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod capture;
mod encode;
mod h264;
mod input;
mod stream;
mod tls;
mod web;

use access::Access;
use serde::Serialize;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::Manager;

const DEFAULT_PORT: u16 = 8790;

// ---- 기록 파일: %APPDATA%/local.remotedesk.app/remotedesk.log ----
static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
pub fn log(s: &str) {
    use std::io::Write;
    let Some(p) = LOG_PATH.get() else { return };
    let t = chrono_like_now();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{t} {s}");
    }
}
fn chrono_like_now() -> String {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let s = d.as_secs() + 9 * 3600; // 한국 시간
    format!("{:02}:{:02}:{:02}.{:03}", (s / 3600) % 24, (s / 60) % 60, s % 60, d.subsec_millis())
}
struct FileLogger;
impl ::log::Log for FileLogger {
    fn enabled(&self, m: &::log::Metadata) -> bool {
        m.level() <= ::log::Level::Warn || (m.level() <= ::log::Level::Info && m.target().contains("ice"))
    }
    fn log(&self, r: &::log::Record) {
        if self.enabled(r.metadata()) {
            log(&format!("[{} {}] {}", r.level(), r.target(), r.args()));
        }
    }
    fn flush(&self) {}
}

#[derive(Clone, Default, Serialize)]
pub struct Stats {
    pub fps: u64,
    pub kbps: u64,
    pub encode_ms: f64,
    pub convert_ms: f64,
}

#[derive(Clone, Default, Serialize)]
pub struct SessionInfo {
    pub active: bool,
    pub device: String,
    pub state: String,
    pub since: u64,
    pub stats: Stats,
}

#[derive(Default)]
struct ServerInfo {
    on: bool,
    url: Option<String>,
    error: Option<String>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

pub struct App {
    pub access: Mutex<Access>,
    session: tokio::sync::Mutex<Option<stream::Session>>,
    info: Mutex<(u64, SessionInfo)>,
    server: Mutex<ServerInfo>,
    counter: AtomicU64,
    pair: Mutex<Option<(String, String)>>,
    port: u16,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl App {
    pub fn next_session_id(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst) + 1
    }
    pub fn set_state(&self, id: u64, s: &str) {
        let mut i = self.info.lock().unwrap();
        if i.0 == id {
            i.1.state = s.to_string();
        }
        drop(i);
        log(&format!("연결#{id}: {s}"));
    }
    pub fn set_stats(&self, id: u64, s: Stats) {
        let mut i = self.info.lock().unwrap();
        if i.0 == id {
            i.1.stats = s;
        }
    }
    pub fn bump(&self) {}

    pub async fn replace_session(&self, s: stream::Session, device: String) {
        let id = s.id;
        let old = self.session.lock().await.replace(s);
        *self.info.lock().unwrap() =
            (id, SessionInfo { active: true, device, state: "연결 준비".into(), since: now_secs(), stats: Stats::default() });
        if let Some(old) = old {
            old.stop.store(true, Ordering::SeqCst);
        }
    }

    pub async fn end_session(&self, id: u64) {
        let mut g = self.session.lock().await;
        if g.as_ref().map(|s| s.id) == Some(id) {
            let s = g.take().unwrap();
            drop(g);
            s.stop.store(true, Ordering::SeqCst);
            let mut i = self.info.lock().unwrap();
            if i.0 == id {
                i.1.active = false;
            }
        }
    }

    async fn disconnect(&self) {
        let id = self.session.lock().await.as_ref().map(|s| s.id);
        if let Some(id) = id {
            self.set_state(id, "PC에서 끊음");
            self.end_session(id).await;
        }
    }
}

async fn start_server(app: Arc<App>) -> Result<(), String> {
    stop_server(&app);
    let a = app.clone();
    let st = tokio::task::spawn_blocking(move || a.access.lock().unwrap().status()).await.map_err(|e| e.to_string())?;
    let ip = st.ip.clone().ok_or(st.error.clone().unwrap_or_else(|| "Tailscale 주소가 없습니다.".into()))?;
    let addr: SocketAddr = format!("{ip}:{}", app.port).parse().map_err(|e| format!("{e}"))?;
    let tls = tls::Shared::default();
    let cert = st.dns.clone().zip(LOG_PATH.get().and_then(|p| p.parent()).map(PathBuf::from));
    let listener = tls::Dual::bind(addr, tls.clone(), cert).await.map_err(|e| format!("{addr} 를 열지 못했습니다: {e}"))?;
    let url = format!("http://{addr}/");
    let dns = st.dns.as_ref().map(|d| format!("{d}:{}", app.port));
    let ctx = web::Ctx { app: app.clone(), host: addr.to_string(), dns, tls };
    let router = web::router(ctx).into_make_service_with_connect_info::<SocketAddr>();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let app2 = app.clone();
    tokio::spawn(async move {
        let r = axum::serve(axum::serve::ListenerExt::tap_io(listener, |_| {}), router)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
        if let Err(e) = r {
            let mut s = app2.server.lock().unwrap();
            s.on = false;
            s.error = Some(format!("서버 멈춤: {e}"));
        }
    });
    let mut s = app.server.lock().unwrap();
    s.on = true;
    s.url = Some(url.clone());
    s.error = None;
    s.shutdown = Some(tx);
    log(&format!("휴대폰 입구: {url}"));
    Ok(())
}

fn stop_server(app: &App) {
    let mut s = app.server.lock().unwrap();
    if let Some(tx) = s.shutdown.take() {
        let _ = tx.send(());
    }
    s.on = false;
    s.url = None;
}

// ---- PC 창에서 부르는 명령 ----

#[tauri::command]
async fn get_state(app: tauri::State<'_, Arc<App>>) -> Result<serde_json::Value, String> {
    let a = app.inner().clone();
    let (ts, peers, allowed, pair_left) = tokio::task::spawn_blocking(move || {
        let mut acc = a.access.lock().unwrap();
        let ts = acc.status();
        (ts, acc.peers().to_vec(), acc.allowed.clone(), acc.pair_expires_in())
    })
    .await
    .map_err(|e| e.to_string())?;
    let mut pair = app.pair.lock().unwrap();
    if pair_left.is_none() {
        *pair = None;
    }
    let s = app.server.lock().unwrap();
    let devices: Vec<_> = peers
        .iter()
        .filter(|p| p.mine)
        .map(|p| {
            serde_json::json!({
                "id": p.id, "name": p.name, "os": p.os, "online": p.online,
                "allowed": allowed.iter().any(|a| a.id == p.id),
                "lastSeen": allowed.iter().find(|a| a.id == p.id).map(|a| a.last_seen).unwrap_or(0),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "tailscale": ts,
        "server": { "on": s.on, "url": s.url, "error": s.error },
        "devices": devices,
        "session": app.info.lock().unwrap().1.clone(),
        "pair": pair.as_ref().map(|(url, svg)| serde_json::json!({ "url": url, "svg": svg, "left": pair_left })),
    }))
}

#[tauri::command]
async fn set_allowed(app: tauri::State<'_, Arc<App>>, id: String, on: bool) -> Result<(), String> {
    app.access.lock().unwrap().set_allowed(&id, on);
    if !on {
        app.disconnect().await; // 허락을 끄면 지금 연결도 끊습니다
    }
    Ok(())
}

#[tauri::command]
fn make_qr(app: tauri::State<'_, Arc<App>>) -> Result<(), String> {
    let base = app.server.lock().unwrap().url.clone().ok_or("먼저 서버를 켜 주세요.")?;
    let code = app.access.lock().unwrap().new_pair_code();
    let url = format!("{base}pair?c={code}");
    let svg = qrcode::QrCode::new(url.as_bytes())
        .map_err(|e| e.to_string())?
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(220, 220)
        .build();
    *app.pair.lock().unwrap() = Some((url, svg));
    Ok(())
}

#[tauri::command]
fn cancel_qr(app: tauri::State<'_, Arc<App>>) {
    app.access.lock().unwrap().cancel_pair();
    *app.pair.lock().unwrap() = None;
}

#[tauri::command]
async fn set_server(app: tauri::State<'_, Arc<App>>, on: bool) -> Result<(), String> {
    let a = app.inner().clone();
    if on {
        let r = start_server(a.clone()).await;
        if let Err(e) = &r {
            a.server.lock().unwrap().error = Some(e.clone());
        }
        r
    } else {
        a.disconnect().await;
        stop_server(&a);
        Ok(())
    }
}

#[tauri::command]
async fn disconnect(app: tauri::State<'_, Arc<App>>) -> Result<(), String> {
    app.disconnect().await;
    Ok(())
}

fn main() {
    let port = std::env::var("REMOTEDESK_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
    tauri::Builder::default()
        .setup(move |handle| {
            let dir: PathBuf = handle.path().app_data_dir().unwrap_or_else(|_| PathBuf::from("."));
            let _ = std::fs::create_dir_all(&dir);
            let _ = LOG_PATH.set(dir.join("remotedesk.log"));
            let _ = ::log::set_logger(&FileLogger).map(|()| ::log::set_max_level(::log::LevelFilter::Info));
            log("---- RemoteDesk 시작 ----");
            let app = Arc::new(App {
                access: Mutex::new(Access::new(dir.join("devices.json"))),
                session: tokio::sync::Mutex::new(None),
                info: Mutex::new((0, SessionInfo::default())),
                server: Mutex::new(ServerInfo::default()),
                counter: AtomicU64::new(0),
                pair: Mutex::new(None),
                port,
            });
            handle.manage(app.clone());
            tauri::async_runtime::spawn(async move {
                if let Err(e) = start_server(app.clone()).await {
                    app.server.lock().unwrap().error = Some(e);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_state, set_allowed, make_qr, cancel_qr, set_server, disconnect])
        .run(tauri::generate_context!())
        .expect("RemoteDesk를 시작하지 못했습니다");
}
