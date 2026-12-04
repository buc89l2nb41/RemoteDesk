// 휴대폰용 작은 웹서버. PC의 Tailscale 주소에만 열립니다.
use crate::App;
use axum::extract::{ConnectInfo, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::extract::ws::WebSocketUpgrade;
use axum::Router;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::Arc;

const INDEX: &str = include_str!("../../phone/index.html");
const APP_JS: &str = include_str!("../../phone/app.js");
const APP_CSS: &str = include_str!("../../phone/app.css");

#[derive(Clone)]
pub struct Ctx {
    pub app: Arc<App>,
    pub host: String,        // "100.x.y.z:port"
    pub dns: Option<String>, // "내PC.xxx.ts.net:port" (https용)
    pub tls: crate::tls::Shared,
}

impl Ctx {
    fn is_me(&self, host: &str) -> bool {
        host == self.host || Some(host) == self.dns.as_deref()
    }
}

fn page(title: &str, body: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html lang=ko><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'>\
<title>RemoteDesk</title><style>body{{font-family:system-ui,sans-serif;background:#0f172a;color:#e2e8f0;padding:24px;line-height:1.6}}\
h1{{font-size:20px}}a{{color:#93c5fd}}</style><h1>{title}</h1><p>{body}</p></html>"
    ))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// 모든 요청: 주소 확인 → 내 Tailscale 기기인지 → (QR 말고는) 허락된 기기인지
async fn guard(State(ctx): State<Ctx>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request, next: Next) -> Response {
    // 다른 이름으로 들어오는 요청(DNS rebinding)은 받지 않습니다.
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(String::from).or_else(|| req.uri().authority().map(|a| a.to_string()));
    let host_ok = host.as_deref().is_some_and(|h| ctx.is_me(h));
    if !host_ok {
        return (StatusCode::FORBIDDEN, "wrong host").into_response();
    }
    let ip = addr.ip().to_string();
    let app = ctx.app.clone();
    let peer = tokio::task::spawn_blocking(move || app.access.lock().unwrap().peer_for(&ip)).await.ok().flatten();
    crate::log(&format!("요청 {} {} from {} → {}", req.method(), req.uri().path(), addr.ip(), peer.as_ref().map(|p| p.name.as_str()).unwrap_or("모르는 기기")));
    let Some(peer) = peer else {
        return (
            StatusCode::FORBIDDEN,
            page("들어올 수 없는 기기입니다", "이 PC와 같은 Tailscale 계정의 기기만 들어올 수 있습니다."),
        )
            .into_response();
    };
    let path = req.uri().path().to_string();
    if path == "/pair" {
        let mut req = req;
        req.extensions_mut().insert(peer);
        return next.run(req).await;
    }
    let allowed = ctx.app.access.lock().unwrap().is_allowed(&peer);
    if !allowed {
        crate::log(&format!("  허락 안 된 기기: {}", peer.name));
    }
    if !allowed {
        return (
            StatusCode::FORBIDDEN,
            page(
                "아직 허락되지 않은 기기입니다",
                &format!(
                    "이 기기: <b>{}</b><br>PC의 RemoteDesk 창에서 이 기기를 체크하거나, 창의 [QR 만들기]로 나온 QR을 이 휴대폰으로 찍어 주세요.",
                    esc(&peer.name)
                ),
            ),
        )
            .into_response();
    }
    let mut req = req;
    req.extensions_mut().insert(peer);
    let mut res = next.run(req).await;
    res.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    res
}

#[derive(Deserialize)]
struct PairQ {
    c: String,
}

async fn pair(
    State(ctx): State<Ctx>,
    axum::Extension(peer): axum::Extension<crate::access::Peer>,
    Query(q): Query<PairQ>,
) -> Response {
    let r = ctx.app.access.lock().unwrap().try_pair(&peer, &q.c);
    match r {
        Ok(()) => {
            ctx.app.bump();
            Redirect::to("/").into_response()
        }
        Err(e) => (StatusCode::FORBIDDEN, page("연결하지 못했습니다", e)).into_response(),
    }
}

#[derive(Deserialize)]
struct WsQ {
    #[serde(default = "d_h")]
    max_h: u32,
    #[serde(default = "d_fps")]
    fps: u32,
    #[serde(default = "d_q")]
    q: u32,
    #[serde(default)]
    codec: String, // "h264" 또는 "jpeg"
}
fn d_h() -> u32 {
    720
}
fn d_fps() -> u32 {
    20
}
fn d_q() -> u32 {
    60
}

async fn ws(
    State(ctx): State<Ctx>,
    axum::Extension(peer): axum::Extension<crate::access::Peer>,
    headers: HeaderMap,
    Query(q): Query<WsQ>,
    up: WebSocketUpgrade,
) -> Response {
    // 다른 사이트의 페이지가 몰래 여는 연결을 막습니다: Origin이 이 주소여야 합니다.
    let origin_ok = headers
        .get(header::ORIGIN)
        .and_then(|o| o.to_str().ok())
        .and_then(|o| o.split_once("://"))
        .is_some_and(|(_, h)| ctx.is_me(h));
    if !origin_ok {
        crate::log(&format!("  WebSocket 거절: Origin {:?}", headers.get(header::ORIGIN)));
        return (StatusCode::FORBIDDEN, "bad origin").into_response();
    }
    let p = crate::stream::Quality::new(q.max_h, q.q, q.fps);
    let h264 = q.codec == "h264";
    crate::log(&format!(
        "  WebSocket 시작: {} ({}, {}p, 품질 {}, {}fps)",
        peer.name,
        if h264 { "H.264" } else { "JPEG" },
        q.max_h,
        q.q,
        q.fps
    ));
    let app = ctx.app.clone();
    let name = peer.name.clone();
    up.on_upgrade(move |socket| crate::stream::run(app, socket, name, p, h264))
}

/// https 주소 (준비됐을 때만). http로 연 휴대폰이 H.264를 쓰려고 옮겨 갈 곳입니다.
async fn https_url(State(ctx): State<Ctx>) -> Response {
    let ready = ctx.tls.read().unwrap().is_some();
    let url = ctx.dns.as_ref().filter(|_| ready).map(|d| format!("https://{d}/"));
    axum::Json(serde_json::json!({ "url": url })).into_response()
}

async fn get_prefs(State(ctx): State<Ctx>, axum::Extension(peer): axum::Extension<crate::access::Peer>) -> Response {
    let v = ctx.app.access.lock().unwrap().prefs(&peer.id);
    axum::Json(if v.is_object() { v } else { serde_json::json!({}) }).into_response()
}

async fn set_prefs(
    State(ctx): State<Ctx>,
    axum::Extension(peer): axum::Extension<crate::access::Peer>,
    headers: HeaderMap,
    body: String,
) -> Response {
    // 다른 사이트가 몰래 보내는 요청을 막습니다 (이 머리글은 다른 사이트에서 붙일 수 없음).
    if headers.get("x-remotedesk").is_none() {
        return (StatusCode::FORBIDDEN, "missing header").into_response();
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json").into_response();
    };
    if ctx.app.access.lock().unwrap().set_prefs(&peer.id, v) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        (StatusCode::BAD_REQUEST, "not saved (not an allowed device, or over 4KB)").into_response()
    }
}

pub fn router(ctx: Ctx) -> Router {
    Router::new()
        .route("/", get(|| async { Html(INDEX) }))
        .route("/app.js", get(|| async { ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], APP_JS) }))
        .route("/app.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], APP_CSS) }))
        .route("/pair", get(pair))
        .route("/ws", get(ws))
        .route("/api/https", get(https_url))
        .route("/api/prefs", get(get_prefs).post(set_prefs))
        .layer(middleware::from_fn_with_state(ctx.clone(), guard))
        .with_state(ctx)
}
