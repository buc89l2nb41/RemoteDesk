// RemoteDesk 휴대폰 화면: WebRTC로 PC 화면을 받고, 터치·키를 데이터 채널로 보냅니다.
"use strict";
const $ = (s) => document.querySelector(s);
const video = $("#v"), stage = $("#stage"), statusBox = $("#status"), statusText = $("#statusText");
const store = { get(k, d) { try { return localStorage.getItem(k) ?? d; } catch { return d; } }, set(k, v) { try { localStorage.setItem(k, v); } catch {} } };

let ws = null, stats = {}, rtt = null, decoder = null, waitKey = true, ts = 0, frames = 0, gen = 0, forceJpeg = false;
const ctx = video.getContext("2d");
const quality = $("#quality");
quality.value = store.get("rd.maxw", "1280");

function showStatus(text, retry) {
  statusText.textContent = text;
  $("#retry").hidden = !retry;
  statusBox.classList.add("show");
}
function hideStatus() { statusBox.classList.remove("show"); }

function send(m) { if (ws && ws.readyState === 1) ws.send(JSON.stringify(m)); }
const ack = (g) => { if (g === gen) send({ t: "ack" }); };

// https이고 이 브라우저가 H.264를 직접 풀 수 있으면 H.264, 아니면 사진(JPEG)
function wantMode() { return !forceJpeg && location.protocol === "https:" && "VideoDecoder" in window ? "h264" : "jpeg"; }

// SPS에서 코덱 이름(avc1.xxxxxx) 찾기
function codecOf(d) {
  for (let i = 0; i + 4 < d.length; i++) {
    if (d[i] === 0 && d[i + 1] === 0 && d[i + 2] === 1 && (d[i + 3] & 0x1f) === 7) {
      const h = (x) => x.toString(16).padStart(2, "0");
      return "avc1." + h(d[i + 4]) + h(d[i + 5]) + h(d[i + 6]);
    }
  }
  return null;
}

async function makeDecoder(codec, g) {
  const cfg = { codec, optimizeForLatency: true };
  try {
    const sup = await VideoDecoder.isConfigSupported(cfg);
    if (!sup.supported) throw new Error("지원 안 됨");
  } catch {
    forceJpeg = true; // 이 브라우저는 H.264를 못 풂 → 사진 방식으로 다시
    connect();
    return null;
  }
  const dec = new VideoDecoder({
    output: (f) => { ctx.drawImage(f, 0, 0, video.width, video.height); f.close(); frames++; ack(g); },
    error: () => { decoder = null; waitKey = true; send({ t: "keyframe" }); },
  });
  dec.configure(cfg);
  return dec;
}

function connect() {
  gen++;
  const g = gen;
  if (ws) { try { ws.onclose = null; ws.close(); } catch {} }
  if (decoder) { try { decoder.close(); } catch {} decoder = null; }
  waitKey = true;
  showStatus("연결하는 중…", false);
  const mode = wantMode();
  const w = Number(quality.value);
  const q = new URLSearchParams({ mode, max_w: w, fps: 30, kbps: w > 1280 ? 8000 : 4000, q: w > 1280 ? 70 : 60 });
  ws = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws?${q}`);
  ws.binaryType = "arraybuffer";
  ws.onopen = () => showStatus("화면 기다리는 중…", false);
  ws.onclose = () => { if (g === gen) showStatus("연결이 끊겼습니다.", true); };
  ws.onmessage = async (e) => {
    if (g !== gen) return;
    if (typeof e.data === "string") {
      let m; try { m = JSON.parse(e.data); } catch { return; }
      if (m.t === "hello") { video.width = m.w; video.height = m.h; stats.mode = m.mode; layout(); }
      else if (m.t === "stats") Object.assign(stats, m);
      else if (m.t === "pong") rtt = performance.now() - m.n;
      return;
    }
    const b = new Uint8Array(e.data);
    const kind = b[0], key = b[1] === 1, data = b.subarray(2);
    if (kind === 2) {
      try {
        const bmp = await createImageBitmap(new Blob([data], { type: "image/jpeg" }));
        ctx.drawImage(bmp, 0, 0, video.width, video.height);
        bmp.close && bmp.close();
        frames++;
      } catch {}
      ack(g);
    } else if (kind === 1) {
      if (!decoder) {
        if (!key) { ack(g); return; }
        const codec = codecOf(data);
        if (!codec) { ack(g); return; }
        decoder = await makeDecoder(codec, g);
        if (!decoder || g !== gen) return;
        waitKey = false;
      }
      if (waitKey && !key) { ack(g); return; }
      waitKey = false;
      try { decoder.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: (ts += 33333), data })); }
      catch { ack(g); decoder = null; waitKey = true; send({ t: "keyframe" }); }
    }
    if (statusBox.classList.contains("show") && frames > 0) hideStatus();
  };
}
$("#retry").onclick = connect;
quality.onchange = () => { store.set("rd.maxw", quality.value); connect(); };

// ---- 화면 배치 (확대/이동) ----
let view = { z: 1, x: 0, y: 0 }; // 확대 배율, 이동(px)
function baseRect() {
  const W = stage.clientWidth, H = stage.clientHeight;
  const vw = video.width || 16, vh = video.height || 9;
  const s = Math.min(W / vw, H / vh);
  return { w: vw * s, h: vh * s, left: (W - vw * s) / 2, top: (H - vh * s) / 2, W, H };
}
function clampView() {
  const b = baseRect();
  const w = b.w * view.z, h = b.h * view.z;
  // 확대했을 때 화면 밖으로 너무 나가지 않게
  const lx = b.left - (w - b.w) / 2 + view.x, ty = b.top - (h - b.h) / 2 + view.y;
  let nx = view.x, ny = view.y;
  if (w <= b.W) nx = 0; else { if (lx > 0) nx -= lx; if (lx + w < b.W) nx += b.W - (lx + w); }
  if (h <= b.H) ny = 0; else { if (ty > 0) ny -= ty; if (ty + h < b.H) ny += b.H - (ty + h); }
  view.x = nx; view.y = ny;
}
function layout() {
  document.documentElement.style.setProperty("--barh", $("#bar").offsetHeight + "px");
  clampView();
  const b = baseRect();
  const w = b.w * view.z, h = b.h * view.z;
  video.style.width = w + "px";
  video.style.height = h + "px";
  video.style.left = b.left - (w - b.w) / 2 + view.x + "px";
  video.style.top = b.top - (h - b.h) / 2 + view.y + "px";
}
window.addEventListener("resize", () => setTimeout(layout, 50));
$("#fit").onclick = () => { view = { z: 1, x: 0, y: 0 }; layout(); };

// 화면 위 손가락 위치 → PC 화면 비율 (0~1)
function toPc(cx, cy) {
  const r = video.getBoundingClientRect();
  return { x: Math.min(1, Math.max(0, (cx - r.left) / r.width)), y: Math.min(1, Math.max(0, (cy - r.top) / r.height)) };
}

// ---- 터치 ----
// 한 손가락: 탭 = 클릭, 길게 = 오른쪽 클릭, 끌기 = 드래그
// 두 손가락: 벌리기/모으기 = 확대(휴대폰에서만), 확대 중 이동 = 둘러보기, 확대 안 했을 때 위아래 = 스크롤
let one = null, two = null, rightNext = false, lastTap = null;
const LONG_MS = 550, MOVE_PX = 10;

stage.addEventListener("touchstart", (e) => {
  e.preventDefault();
  if (e.touches.length === 1) {
    const t = e.touches[0];
    one = { sx: t.clientX, sy: t.clientY, x: t.clientX, y: t.clientY, drag: false, long: false, cancel: false };
    one.timer = setTimeout(() => {
      if (!one || one.drag) return;
      one.long = true;
      const p = toPc(one.sx, one.sy);
      send({ t: "down", b: 2, ...p }); send({ t: "up", b: 2, ...p });
      if (navigator.vibrate) navigator.vibrate(20);
    }, LONG_MS);
  } else if (e.touches.length === 2) {
    if (one) { clearTimeout(one.timer); if (one.drag) send({ t: "up", b: 0, ...toPc(one.x, one.y) }); one = null; }
    const [a, b] = e.touches;
    two = { d0: Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY), mx: (a.clientX + b.clientX) / 2, my: (a.clientY + b.clientY) / 2, z0: view.z, vx: view.x, vy: view.y, mode: null, acc: 0 };
    two.lx = two.mx; two.ly = two.my;
  }
}, { passive: false });

let movePending = null;
stage.addEventListener("touchmove", (e) => {
  e.preventDefault();
  if (e.touches.length === 1 && one) {
    const t = e.touches[0];
    one.x = t.clientX; one.y = t.clientY;
    if (!one.drag && !one.long && Math.hypot(one.x - one.sx, one.y - one.sy) > MOVE_PX) {
      clearTimeout(one.timer);
      one.drag = true;
      send({ t: "down", b: 0, ...toPc(one.sx, one.sy) });
    }
    if (one.drag && !movePending) {
      movePending = requestAnimationFrame(() => { movePending = null; if (one) send({ t: "move", ...toPc(one.x, one.y) }); });
    }
  } else if (e.touches.length === 2 && two) {
    const [a, b] = e.touches;
    const d = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
    const mx = (a.clientX + b.clientX) / 2, my = (a.clientY + b.clientY) / 2;
    if (!two.mode) {
      if (Math.abs(d / two.d0 - 1) > 0.08) two.mode = "zoom";
      else if (Math.hypot(mx - two.mx, my - two.my) > MOVE_PX) two.mode = view.z > 1.01 ? "zoom" : "scroll";
    }
    if (two.mode === "zoom") {
      const z = Math.min(6, Math.max(1, two.z0 * d / two.d0));
      // 손가락 가운데가 같은 곳을 가리키도록
      const b0 = baseRect();
      const cx = b0.left + b0.w / 2, cy = b0.top + b0.h / 2;
      const k = z / two.z0;
      view.z = z;
      view.x = (two.vx + cx - two.mx) * k - (cx - mx);
      view.y = (two.vy + cy - two.my) * k - (cy - my);
      layout();
    } else if (two.mode === "scroll") {
      two.acc += (my - two.ly) * 4;
      const n = Math.trunc(two.acc / 40) * 40;
      if (n) { send({ t: "wheel", dy: n }); two.acc -= n; }
    }
    two.lx = mx; two.ly = my;
  }
}, { passive: false });

stage.addEventListener("touchend", (e) => {
  e.preventDefault();
  if (one && e.touches.length === 0) {
    clearTimeout(one.timer);
    if (one.drag) send({ t: "up", b: 0, ...toPc(one.x, one.y) });
    else if (!one.long) {
      let p = toPc(one.sx, one.sy);
      // 빠른 두 번 탭은 같은 자리로 (Windows가 더블클릭으로 알아보게)
      const now = performance.now();
      if (lastTap && now - lastTap.t < 450 && Math.hypot(one.sx - lastTap.cx, one.sy - lastTap.cy) < 30) p = lastTap.p;
      lastTap = { t: now, cx: one.sx, cy: one.sy, p };
      const b = rightNext ? 2 : 0;
      send({ t: "move", ...p }); send({ t: "down", b, ...p }); send({ t: "up", b, ...p });
      if (rightNext) { rightNext = false; $("#right").classList.remove("on"); }
    }
    one = null;
  }
  if (e.touches.length < 2) two = null;
}, { passive: false });
stage.addEventListener("touchcancel", () => { if (one?.drag) send({ t: "up", b: 0, ...toPc(one.x, one.y) }); one = null; two = null; });

// 데스크톱 브라우저 시험용: 마우스로도 조작
stage.addEventListener("mousedown", (e) => { send({ t: "down", b: e.button, ...toPc(e.clientX, e.clientY) }); });
stage.addEventListener("mousemove", (e) => { if (e.buttons) send({ t: "move", ...toPc(e.clientX, e.clientY) }); });
stage.addEventListener("mouseup", (e) => { send({ t: "up", b: e.button, ...toPc(e.clientX, e.clientY) }); });
stage.addEventListener("contextmenu", (e) => e.preventDefault());
stage.addEventListener("wheel", (e) => { e.preventDefault(); send({ t: "wheel", dy: -Math.round(e.deltaY) }); }, { passive: false });

// ---- 키 ----
const mods = new Set();
function takeMods() {
  const m = [...mods];
  mods.clear();
  document.querySelectorAll("[data-mod]").forEach((b) => b.classList.remove("on"));
  return m;
}
document.querySelectorAll("[data-key]").forEach((b) => b.onclick = () => send({ t: "key", k: b.dataset.key, mods: takeMods() }));
document.querySelectorAll("[data-mod]").forEach((b) => b.onclick = () => {
  const m = b.dataset.mod;
  mods.has(m) ? mods.delete(m) : mods.add(m);
  b.classList.toggle("on", mods.has(m));
});
document.querySelectorAll("[data-combo]").forEach((b) => b.onclick = () => {
  const parts = b.dataset.combo.split("+");
  send({ t: "key", k: parts.pop(), mods: parts });
});
document.querySelectorAll("[data-wheel]").forEach((b) => b.onclick = () => send({ t: "wheel", dy: 120 * Number(b.dataset.wheel) }));
$("#right").onclick = () => { rightNext = !rightNext; $("#right").classList.toggle("on", rightNext); };

const textRow = $("#textRow"), text = $("#text");
$("#kbd").onclick = () => {
  textRow.hidden = !textRow.hidden;
  $("#kbd").classList.toggle("on", !textRow.hidden);
  if (!textRow.hidden) text.focus();
  setTimeout(layout, 50);
};
function sendText() {
  const s = text.value;
  if (!s) return;
  const m = takeMods();
  if (m.length && s.length === 1) send({ t: "key", k: s, mods: m }); // 예: Ctrl + 글자
  else send({ t: "text", s });
  text.value = "";
}
$("#sendText").onclick = sendText;
text.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); if (text.value) sendText(); else send({ t: "key", k: "Enter", mods: takeMods() }); }
  else if (e.key === "Backspace" && !text.value) { e.preventDefault(); send({ t: "key", k: "Backspace", mods: takeMods() }); }
});

// ---- 숫자 표시 ----
let lastFrames = 0;
setInterval(() => {
  send({ t: "ping", n: performance.now() });
  const shown = frames - lastFrames;
  lastFrames = frames;
  $("#hudText").textContent = `${stats.mode ?? "-"} ${video.width}x${video.height} 보냄${stats.fps ?? "-"} 그림${shown}fps ${stats.kbps ?? "-"}kbps 압축${stats.enc ?? "-"}ms 왕복${rtt == null ? "-" : Math.round(rtt) + "ms"}`;
}, 1000);
document.addEventListener("visibilitychange", () => { if (!document.hidden && (!ws || ws.readyState > 1)) connect(); });

layout();
connect();
