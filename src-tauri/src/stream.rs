// 화면 보내기 + 입력 받기: 휴대폰과 WebSocket 하나로 주고받습니다 (Tailscale 연결 위).
// iPhone 브라우저는 WebRTC에 Tailscale 주소를 쓰지 않아서, 이미 잘 되는 웹 연결을 씁니다.
//
// PC → 휴대폰
//   글자: {"t":"hello",...} {"t":"stats",...} {"t":"pong",...}
//   바이너리: [종류 1=H.264 2=JPEG][키프레임 0/1][내용]
// 휴대폰 → PC
//   글자(JSON): input::Msg (move/down/up/wheel/text/key/ping/keyframe/ack)
use crate::capture::{Capturer, Next};
use crate::encode::{self, out_size, I420, H264};
use crate::input;
use crate::App;
use anyhow::Result;
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 휴대폰이 다 그리지 못한 프레임이 이만큼 쌓이면 새 프레임을 만들지 않고 기다립니다.
const MAX_IN_FLIGHT: i32 = 2;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    H264,
    Jpeg,
}

pub struct Params {
    pub mode: Mode,
    pub max_w: usize,
    pub fps: u32,
    pub kbps: u32,
    pub quality: u8,
}

pub struct Session {
    pub stop: Arc<AtomicBool>,
    pub id: u64,
}

#[derive(Default)]
struct Counters {
    frames: AtomicU64,
    bytes: AtomicU64,
    encode_us: AtomicU64,
    convert_us: AtomicU64,
}

enum Out {
    Text(String),
    Bin(Vec<u8>),
}

pub async fn run(app: Arc<App>, socket: WebSocket, device: String, p: Params) {
    let id = app.next_session_id();
    let stop = Arc::new(AtomicBool::new(false));
    app.replace_session(Session { stop: stop.clone(), id }, device.clone()).await;
    app.set_state(id, &format!("연결됨 ({})", if p.mode == Mode::H264 { "H.264" } else { "사진(JPEG)" }));

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Out>(8);
    let in_flight = Arc::new(AtomicI32::new(0));
    let keyframe = Arc::new(AtomicBool::new(true));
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
        let (stop, keyframe, counters, in_flight, out_tx, app) =
            (stop.clone(), keyframe.clone(), counters.clone(), in_flight.clone(), out_tx.clone(), app.clone());
        std::thread::spawn(move || {
            if let Err(e) = stream_loop(&out_tx, &stop, &keyframe, &counters, &in_flight, &p) {
                app.set_state(id, &format!("화면 보내기 멈춤: {e}"));
            }
            stop.store(true, Ordering::SeqCst);
        });
    }

    // 1초마다 숫자
    {
        let (stop, counters, app, out_tx) = (stop.clone(), counters.clone(), app.clone(), out_tx.clone());
        tokio::spawn(async move {
            let mut last = (0u64, 0u64, 0u64, 0u64);
            while !stop.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let now = (
                    counters.frames.load(Ordering::Relaxed),
                    counters.bytes.load(Ordering::Relaxed),
                    counters.encode_us.load(Ordering::Relaxed),
                    counters.convert_us.load(Ordering::Relaxed),
                );
                let f = now.0 - last.0;
                let per = |us: u64| if f > 0 { us as f64 / f as f64 / 1000.0 } else { 0.0 };
                let s = crate::Stats {
                    fps: f,
                    kbps: (now.1 - last.1) * 8 / 1000,
                    encode_ms: per(now.2 - last.2),
                    convert_ms: per(now.3 - last.3),
                };
                last = now;
                let _ = out_tx.try_send(Out::Text(format!(
                    "{{\"t\":\"stats\",\"fps\":{},\"kbps\":{},\"enc\":{:.1},\"conv\":{:.1}}}",
                    s.fps, s.kbps, s.encode_ms, s.convert_ms
                )));
                app.set_stats(id, s);
            }
        });
    }

    // 받기 (입력)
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
            input::Msg::Ack => {
                let _ = in_flight.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| Some((v - 1).max(0)));
            }
            input::Msg::Ping { n } => {
                let _ = out_tx.try_send(Out::Text(format!("{{\"t\":\"pong\",\"n\":{n}}}")));
            }
            input::Msg::Keyframe => keyframe.store(true, Ordering::SeqCst),
            m => input::handle(m),
        }
    }
    stop.store(true, Ordering::SeqCst);
    drop(out_tx);
    sender.abort();
    app.set_state(id, "끊김");
    app.end_session(id).await;
}

fn stream_loop(
    out: &tokio::sync::mpsc::Sender<Out>,
    stop: &AtomicBool,
    keyframe: &AtomicBool,
    counters: &Counters,
    in_flight: &AtomicI32,
    p: &Params,
) -> Result<()> {
    let interval = Duration::from_secs_f64(1.0 / p.fps.clamp(1, 60) as f64);
    let mut cap: Option<Capturer> = None;
    let mut h264: Option<(H264, I420, usize, usize)> = None; // (압축기, 버퍼, 원본 w, h)
    let mut scaled: Vec<u8> = Vec::new();
    let mut have_frame = false;
    let mut dirty = true;
    let mut last_sent = Instant::now() - Duration::from_secs(10);
    let mut last_key = Instant::now();
    let mut sent_hello = None;
    while !stop.load(Ordering::SeqCst) {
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
        let wait = interval.saturating_sub(last_sent.elapsed()).as_millis().max(1) as u32;
        match c.next(wait) {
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
        if in_flight.load(Ordering::SeqCst) >= MAX_IN_FLIGHT {
            // 휴대폰이 5초 넘게 답이 없으면 (화면 꺼짐 등) 다시 시작하고 키프레임부터 보냅니다.
            if last_sent.elapsed() > Duration::from_secs(5) {
                in_flight.store(0, Ordering::SeqCst);
                keyframe.store(true, Ordering::SeqCst);
            }
            continue;
        }
        if !have_frame || last_sent.elapsed() < interval {
            continue;
        }
        // 화면이 그대로면 보내지 않습니다. 사진 방식은 2초에 한 번은 다시 보냅니다.
        if !dirty && (p.mode == Mode::H264 || last_sent.elapsed() < Duration::from_secs(2)) {
            continue;
        }
        let (sw, sh) = (c.width, c.height);
        let (w, h) = out_size(sw, sh, p.max_w);
        if sent_hello != Some((w, h)) {
            let mode = if p.mode == Mode::H264 { "h264" } else { "jpeg" };
            let _ = out.blocking_send(Out::Text(format!(
                "{{\"t\":\"hello\",\"mode\":\"{mode}\",\"w\":{w},\"h\":{h},\"sw\":{sw},\"sh\":{sh}}}"
            )));
            sent_hello = Some((w, h));
        }
        let cursor = c.cursor.filter(|&(x, y)| x >= 0 && y >= 0).map(|(x, y)| (x as usize * w / sw, y as usize * h / sh));
        let t0 = Instant::now();
        let (data, key, t1) = match p.mode {
            Mode::Jpeg => {
                encode::scale_bgra(&c.buf, sw, sh, &mut scaled, w, h);
                if let Some((x, y)) = cursor {
                    encode::draw_cursor_bgra(&mut scaled, w, h, x, y);
                }
                let t1 = Instant::now();
                (encode::jpeg(&scaled, w, h, p.quality)?, true, t1)
            }
            Mode::H264 => {
                if h264.as_ref().map(|e| (e.2, e.3)) != Some((sw, sh)) {
                    h264 = Some((H264::new(p.kbps * 1000, p.fps as f32)?, I420::new(w, h), sw, sh));
                    keyframe.store(true, Ordering::SeqCst);
                }
                let (enc, yuv, _, _) = h264.as_mut().unwrap();
                yuv.fill_from_bgra(&c.buf, sw, sh);
                if let Some((x, y)) = cursor {
                    yuv.draw_cursor(x, y);
                }
                let t1 = Instant::now();
                if keyframe.swap(false, Ordering::SeqCst) || last_key.elapsed() > Duration::from_secs(20) {
                    enc.force_key();
                    last_key = Instant::now();
                }
                let d = enc.encode(yuv)?;
                let key = encode::h264_info(&d).0;
                (d, key, t1)
            }
        };
        let t2 = Instant::now();
        last_sent = t0;
        dirty = false;
        if data.is_empty() {
            continue;
        }
        counters.convert_us.fetch_add((t1 - t0).as_micros() as u64, Ordering::Relaxed);
        counters.encode_us.fetch_add((t2 - t1).as_micros() as u64, Ordering::Relaxed);
        counters.frames.fetch_add(1, Ordering::Relaxed);
        counters.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        let mut msg = Vec::with_capacity(data.len() + 2);
        msg.push(if p.mode == Mode::H264 { 1 } else { 2 });
        msg.push(key as u8);
        msg.extend_from_slice(&data);
        in_flight.fetch_add(1, Ordering::SeqCst);
        if out.blocking_send(Out::Bin(msg)).is_err() {
            break;
        }
    }
    Ok(())
}
