// 화면 보내기 + 입력 받기: 휴대폰과 WebSocket 하나로 주고받습니다 (Tailscale 연결 위).
// (iPhone 브라우저는 WebRTC에 Tailscale 주소를 쓰지 않아서, 이미 잘 되는 웹 연결을 씁니다.)
//
// PC → 휴대폰
//   글자: {"t":"hello",...} {"t":"cur",x,y} {"t":"stats",...} {"t":"pong",...}
//   바이너리: H.264 한 장 (00 00 00 01로 시작) 또는 JPEG 한 장 (FF D8로 시작)
// 휴대폰 → PC
//   글자(JSON): input::Msg (rel/move/down/up/wheel/key/text/ping/ack/quality)
use crate::capture::{Capturer, Next};
use crate::encode::{self, out_size};
use crate::h264::H264;
use crate::input;
use crate::App;
use anyhow::Result;
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 휴대폰이 다 그리지 못한 프레임이 이만큼 쌓이면 새 프레임을 만들지 않고 기다립니다.
/// H.264는 한 장이 작아서 더 많이 (왕복이 느린 LTE에서도 설정한 장수를 지키려고).
const MAX_JPEG: i32 = 2;
const MAX_H264: i32 = 4;

/// 휴대폰에서 바로 바꿀 수 있는 화질
pub struct Quality {
    pub max_h: AtomicU32,
    pub q: AtomicU32,
    pub fps: AtomicU32,
    pub changed: AtomicBool,
}

impl Quality {
    pub fn new(max_h: u32, q: u32, fps: u32) -> Self {
        let s = Self { max_h: 0.into(), q: 0.into(), fps: 0.into(), changed: true.into() };
        s.set(max_h, q, fps);
        s
    }
    pub fn set(&self, max_h: u32, q: u32, fps: u32) {
        self.max_h.store(max_h.clamp(100, 2160), Ordering::SeqCst);
        self.q.store(q.clamp(20, 95), Ordering::SeqCst);
        self.fps.store(fps.clamp(1, 60), Ordering::SeqCst);
        self.changed.store(true, Ordering::SeqCst);
    }
}

pub struct Session {
    pub stop: Arc<AtomicBool>,
    pub id: u64,
}

#[derive(Default)]
struct Counters {
    frames: AtomicU64,
    /// 그중 화면이 실제로 바뀐 장 (같은 화면을 다시 보낸 것은 빼고). 장/초 표시에 씁니다.
    fresh: AtomicU64,
    /// 제때 처리한 차례 x1000: 보낸 장 + 화면이 그대로라 보낼 것이 없던 차례. 밀리면 줄어듭니다. 휴대폰의 장/초 표시에 씁니다.
    kept: AtomicU64,
    bytes: AtomicU64,
    encode_us: AtomicU64,
    convert_us: AtomicU64,
}

enum Out {
    Text(String),
    Bin(Vec<u8>),
}

pub async fn run(app: Arc<App>, socket: WebSocket, device: String, quality: Quality, h264: bool) {
    let id = app.next_session_id();
    let stop = Arc::new(AtomicBool::new(false));
    app.replace_session(Session { stop: stop.clone(), id }, device.clone()).await;
    app.set_state(id, "연결됨");

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Out>(8);
    let in_flight = Arc::new(AtomicI32::new(0));
    let quality = Arc::new(quality);
    let counters = Arc::new(Counters::default());

    // 보내기
    let stop_s = stop.clone();
    let sender = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            let r = match m {
                Out::Text(s) => ws_tx.send(Message::Text(s.into())).await,
                Out::Bin(b) => ws_tx.send(Message::Binary(b.into())).await,
            };
            if r.is_err() || stop_s.load(Ordering::SeqCst) {
                break;
            }
        }
        let _ = ws_tx.send(Message::Close(None)).await;
    });

    // 캡처·압축 스레드
    {
        let (stop, quality, counters, in_flight, out_tx, app) =
            (stop.clone(), quality.clone(), counters.clone(), in_flight.clone(), out_tx.clone(), app.clone());
        std::thread::spawn(move || {
            if let Err(e) = stream_loop(&out_tx, &stop, &quality, &counters, &in_flight, h264) {
                app.set_state(id, &format!("화면 보내기 멈춤: {e}"));
            }
            stop.store(true, Ordering::SeqCst);
        });
    }

    // PC의 한/영 상태를 휴대폰에 알립니다 (휴대폰 키보드 글자가 따라 바뀜)
    {
        let (stop, out_tx) = (stop.clone(), out_tx.clone());
        std::thread::spawn(move || {
            let mut last: Option<Option<bool>> = None;
            while !stop.load(Ordering::SeqCst) {
                let now = input::ime_korean();
                if last != Some(now) {
                    let v = match now {
                        Some(true) => "true",
                        Some(false) => "false",
                        None => "null",
                    };
                    if out_tx.blocking_send(Out::Text(format!("{{\"t\":\"ime\",\"ko\":{v}}}"))).is_err() {
                        break;
                    }
                    last = Some(now);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }

    // 1초마다 숫자
    {
        let (stop, counters, app, out_tx) = (stop.clone(), counters.clone(), app.clone(), out_tx.clone());
        tokio::spawn(async move {
            let mut last = (0u64, 0u64, 0u64, 0u64, 0u64);
            let mut last_kept = 0;
            while !stop.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let now = (
                    counters.frames.load(Ordering::Relaxed),
                    counters.bytes.load(Ordering::Relaxed),
                    counters.encode_us.load(Ordering::Relaxed),
                    counters.convert_us.load(Ordering::Relaxed),
                    counters.fresh.load(Ordering::Relaxed),
                );
                let f = now.0 - last.0;
                let per = |us: u64| if f > 0 { us as f64 / f as f64 / 1000.0 } else { 0.0 };
                let s = crate::Stats {
                    fps: now.4 - last.4,
                    kbps: (now.1 - last.1) * 8 / 1000,
                    encode_ms: per(now.2 - last.2),
                    convert_ms: per(now.3 - last.3),
                };
                last = now;
                let kept = counters.kept.load(Ordering::Relaxed);
                let keep = (kept - last_kept + 500) / 1000;
                last_kept = kept;
                let _ = out_tx.try_send(Out::Text(format!(
                    "{{\"t\":\"stats\",\"fps\":{},\"keep\":{keep},\"kbps\":{},\"enc\":{:.1},\"conv\":{:.1}}}",
                    s.fps, s.kbps, s.encode_ms, s.convert_ms
                )));
                app.set_stats(id, s);
            }
        });
    }

    // 받기 (입력)
    let (mut acks, mut logs) = (0u32, 0);
    while let Some(Ok(msg)) = ws_rx.next().await {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Message::Text(t) = msg else {
            if matches!(msg, Message::Close(_)) {
                break;
            }
            continue;
        };
        let Ok(m) = serde_json::from_str::<input::Msg>(t.as_str()) else { continue };
        match m {
            input::Msg::Log { s } => {
                logs += 1;
                if logs <= 30 {
                    let s: String = s.chars().filter(|c| !c.is_control()).take(400).collect();
                    crate::log(&format!("  휴대폰#{id}: {s}"));
                }
            }
            input::Msg::Ack => {
                acks += 1;
                let _ = in_flight.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| Some((v - 1).max(0)));
            }
            input::Msg::Ping { n } => {
                let _ = out_tx.try_send(Out::Text(format!("{{\"t\":\"pong\",\"n\":{n}}}")));
            }
            input::Msg::Quality { max_h, q, fps } => quality.set(max_h, q, fps),
            m => input::handle(m),
        }
    }
    stop.store(true, Ordering::SeqCst);
    drop(out_tx);
    sender.abort();
    input::release_all();
    crate::log(&format!("  연결#{id}: 보낸 화면 {}장, 휴대폰이 그린 화면 {acks}장", counters.frames.load(Ordering::Relaxed)));
    app.set_state(id, "끊김");
    app.end_session(id).await;
}

/// 크기나 선명도가 바뀌면 압축기를 새로 만들어 (첫 장 = 키프레임) 한 장 압축합니다.
fn h264_frame(enc: &mut Option<H264>, bgra: &[u8], key: (usize, usize, u32)) -> Result<Vec<u8>> {
    if enc.as_ref().map(|e| e.key) != Some(key) {
        *enc = None;
        *enc = Some(H264::new(key.0, key.1, key.2)?);
    }
    enc.as_mut().unwrap().encode(bgra)
}

fn stream_loop(
    out: &tokio::sync::mpsc::Sender<Out>,
    stop: &AtomicBool,
    quality: &Quality,
    counters: &Counters,
    in_flight: &AtomicI32,
    mut h264: bool,
) -> Result<()> {
    let mut enc: Option<H264> = None;
    let mut nudges = 0;
    let mut cap: Option<Capturer> = None;
    let mut scaled: Vec<u8> = Vec::new();
    let mut have_frame = false;
    let mut dirty = true;
    let mut last_sent = Instant::now() - Duration::from_secs(10);
    let mut sent_hello = None;
    let mut sent_cursor: Option<Option<(i32, i32)>> = None;
    while !stop.load(Ordering::SeqCst) {
        let interval = Duration::from_secs_f64(1.0 / quality.fps.load(Ordering::Relaxed) as f64);
        if cap.is_none() {
            match Capturer::new() {
                Ok(c) => cap = Some(c),
                Err(_) => {
                    // 잠금 화면·UAC 창 등에서는 잠시 캡처가 안 됩니다. 다시 시도합니다.
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            }
        }
        let c = cap.as_mut().unwrap();
        let wait = interval.saturating_sub(last_sent.elapsed()).as_millis().clamp(1, 100) as u32;
        let max = if h264 { MAX_H264 } else { MAX_JPEG };
        let idle = have_frame && !dirty && in_flight.load(Ordering::SeqCst) < max;
        let next = c.next(wait);
        if idle {
            // 보낼 차례가 지났는데 화면이 그대로라 쉰 시간
            let rest = c.waited.min(last_sent.elapsed().saturating_sub(interval));
            counters.kept.fetch_add((rest.as_secs_f64() / interval.as_secs_f64() * 1000.0) as u64, Ordering::Relaxed);
        }
        match next {
            Ok(Next::Frame) => {
                have_frame = true;
                dirty = true;
            }
            Ok(Next::Same) => {}
            Err(_) => {
                cap = None; // 화면 크기 바뀜 등 → 다시 엽니다
                continue;
            }
        }
        if quality.changed.swap(false, Ordering::SeqCst) {
            dirty = true;
        }
        // 영상을 푸는 쪽이 마지막 장을 붙들고 다음 장을 기다릴 수 있어서, 답이 없으면 같은 화면을 두 번까지 더 보냅니다 (아주 작음).
        let waiting = in_flight.load(Ordering::SeqCst);
        let nudge = h264 && waiting > 0 && nudges < 2 && last_sent.elapsed() > Duration::from_millis(150);
        if waiting >= max && !nudge {
            // 휴대폰이 5초 넘게 답이 없으면 (화면 꺼짐 등) 다시 시작합니다.
            if last_sent.elapsed() > Duration::from_secs(5) {
                in_flight.store(0, Ordering::SeqCst);
            }
            continue;
        }
        if !have_frame || last_sent.elapsed() < interval {
            continue;
        }
        // 화면이 그대로면 보내지 않습니다. 2초에 한 번은 다시 보냅니다.
        if !dirty && !nudge && last_sent.elapsed() < Duration::from_secs(2) {
            continue;
        }
        let (sw, sh) = (c.width, c.height);
        let (w, h) = out_size(sw, sh, quality.max_h.load(Ordering::Relaxed) as usize);
        if sent_hello != Some((w, h)) {
            let _ = out.blocking_send(Out::Text(format!(
                "{{\"t\":\"hello\",\"w\":{w},\"h\":{h},\"sw\":{sw},\"sh\":{sh}}}"
            )));
            sent_hello = Some((w, h));
        }
        // 커서 위치 (휴대폰의 '커서 따라 확대'용, 0~1 비율). 바뀌었을 때만 보냅니다.
        if sent_cursor != Some(c.cursor) {
            let msg = match c.cursor {
                Some((x, y)) => format!(
                    "{{\"t\":\"cur\",\"x\":{:.4},\"y\":{:.4}}}",
                    x as f64 / sw as f64,
                    y as f64 / sh as f64
                ),
                None => "{\"t\":\"cur\",\"x\":null,\"y\":null}".to_string(),
            };
            let _ = out.blocking_send(Out::Text(msg));
            sent_cursor = Some(c.cursor);
        }
        let t0 = Instant::now();
        encode::scale_bgra(&c.buf, sw, sh, &mut scaled, w, h);
        if let Some((x, y)) = c.cursor.filter(|&(x, y)| x >= 0 && y >= 0) {
            // 작게 줄인 화면에서도 커서가 보이도록 크기를 키웁니다.
            let scale = if h <= 400 { 1 } else if w <= 1000 { 2 } else { 1 };
            encode::draw_cursor_bgra(&mut scaled, w, h, x as usize * w / sw, y as usize * h / sh, scale);
        }
        let t1 = Instant::now();
        let q = quality.q.load(Ordering::Relaxed);
        let mut data = None;
        if h264 {
            match h264_frame(&mut enc, &scaled, (w, h, q)) {
                Ok(d) => data = Some(d),
                Err(e) => {
                    crate::log(&format!("H.264 안 됨 → JPEG로 보냅니다: {e}"));
                    h264 = false;
                    enc = None;
                }
            }
        }
        let data = match data {
            Some(d) => d,
            None => encode::jpeg(&scaled, w, h, q as u8)?,
        };
        let t2 = Instant::now();
        nudges = if dirty && waiting < max { 0 } else { nudges + 1 };
        // 조금 늦게 보냈어도 다음 장은 제때 보내서, 설정한 장수를 지킵니다.
        last_sent = if last_sent.elapsed() < interval * 2 { last_sent + interval } else { t0 };
        if dirty {
            counters.fresh.fetch_add(1, Ordering::Relaxed);
        }
        if dirty || waiting < max {
            counters.kept.fetch_add(1000, Ordering::Relaxed);
        }
        dirty = false;
        counters.convert_us.fetch_add((t1 - t0).as_micros() as u64, Ordering::Relaxed);
        counters.encode_us.fetch_add((t2 - t1).as_micros() as u64, Ordering::Relaxed);
        counters.frames.fetch_add(1, Ordering::Relaxed);
        counters.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        in_flight.fetch_add(1, Ordering::SeqCst);
        if out.blocking_send(Out::Bin(data)).is_err() {
            break;
        }
    }
    Ok(())
}
