// RemoteDesk 휴대폰 화면
// 위: PC 화면 (H.264 또는 JPEG, 보기 전용) / 아래: 터치패드 + 클릭 버튼 + 버튼식 키보드
"use strict";
const $ = (s) => document.querySelector(s);
// 설정은 PC에 이 기기 이름으로 저장합니다 (휴대폰 브라우저가 저장을 지워도 남도록).
// 페이지가 열릴 때 PC에서 받아 온 값으로 시작합니다.
const prefs = Object.assign({}, window.__prefs || {});
let savePrefsTimer = 0;
const store = {
  get(k, d) { return prefs[k] ?? d; },
  set(k, v) {
    if (prefs[k] === String(v)) return;
    prefs[k] = String(v);
    clearTimeout(savePrefsTimer);
    savePrefsTimer = setTimeout(() => {
      fetch("/api/prefs", { method: "POST", headers: { "content-type": "application/json", "x-remotedesk": "1" }, body: JSON.stringify(prefs) }).catch(() => {});
    }, 400);
  },
};
const cv = $("#v"), ctx = cv.getContext("2d"), screenEl = $("#screen");
const statusBox = $("#status"), statusText = $("#statusText");

// ---------- 설정 (이 휴대폰에만 저장) ----------
const rSel = $("#res"), jSel = $("#jq"), fSel = $("#fps"), spSel = $("#speed");
rSel.value = store.get("rd.res", "720");
jSel.value = store.get("rd.jq", "60");
fSel.value = store.get("rd.fps", "20");
spSel.value = store.get("rd.speed2", "5");
const mouseGain = () => Number(spSel.value) * 0.4; // 마우스 5 = 2배
let tapClick = store.get("rd.tapClick", "0") === "1";
$("#tapClick").checked = tapClick;
function qualityMsg() {
  return { t: "quality", max_h: Number(rSel.value), q: Number(jSel.value), fps: Number(fSel.value) };
}
rSel.onchange = () => { store.set("rd.res", rSel.value); send(qualityMsg()); };
jSel.onchange = () => { store.set("rd.jq", jSel.value); send(qualityMsg()); };
fSel.onchange = () => { store.set("rd.fps", fSel.value); send(qualityMsg()); };
spSel.onchange = () => store.set("rd.speed2", spSel.value);
$("#tapClick").onchange = () => { tapClick = $("#tapClick").checked; store.set("rd.tapClick", tapClick ? "1" : "0"); };

const cSel = $("#codec");
cSel.value = store.get("rd.codec", "h264");
cSel.onchange = () => { store.set("rd.codec", cSel.value); h264Fails = 0; connect(); };

// 마우스 / 키보드: 하나만 보입니다
function showTab(name) {
  $("#mouse").hidden = name !== "mouse";
  $("#kbd").hidden = name !== "kbd";
  $("#tabMouse").classList.toggle("on", name === "mouse");
  $("#tabKbd").classList.toggle("on", name === "kbd");
  curTab = name;
  store.set("rd.tab", name);
  setTimeout(layout, 30);
}
let curTab = "mouse";
$("#tabMouse").onclick = () => showTab("mouse");
$("#tabKbd").onclick = () => showTab("kbd");

// 화면을 톡 치면 설정·확대 버튼이 3초 동안 보입니다 (유튜브처럼)
const overlay = $("#overlay");
let overlayTimer = 0;
function showOverlay(on) {
  clearTimeout(overlayTimer);
  overlay.classList.toggle("show", on);
  if (on) overlayTimer = setTimeout(() => overlay.classList.remove("show"), 3000);
}
const sheet = $("#sheet");
$("#gear").onclick = () => { sheet.hidden = false; showOverlay(false); };
$("#sheetClose").onclick = () => { sheet.hidden = true; };
sheet.addEventListener("click", (e) => { if (e.target === sheet) sheet.hidden = true; });

// ---------- 연결 ----------
let ws = null, gen = 0, stats = {}, rtt = null, frames = 0;
function showStatus(text, retry) { statusText.textContent = text; $("#retry").hidden = !retry; statusBox.classList.add("show"); }
function hideStatus() { statusBox.classList.remove("show"); }
function send(m) { if (ws && ws.readyState === 1) ws.send(JSON.stringify(m)); }

// ---------- H.264 풀기 ----------
// 한 장도 못 그리면 다음 방법으로: 0 = Annex B 형식 (iOS 16은 이것만 됨), 1 = avcC 형식, 2 = JPEG
let h264Fails = 0, decOut = 0, midFails = [], dec = null, decTs = 0, decWatch = 0, codecNow = "";
const useH264 = () => "VideoDecoder" in window && cSel.value === "h264" && h264Fails < 2;
const logPc = (s) => send({ t: "log", s });
function closeDec() {
  clearTimeout(decWatch); decWatch = 0;
  try { if (dec && dec.state !== "closed") dec.close(); } catch {}
  dec = null;
}
function h264Failed(g, why) {
  if (g !== gen) return;
  logPc(`H.264 실패 (방법 ${h264Fails}, 숨김 ${document.hidden}, 그린 장 ${decOut}): ${why}`);
  if (document.hidden) { closeDec(); ws.close(); return; } // 다시 보일 때 새로 연결
  if (decOut === 0) h264Fails++;
  else {
    // 잘 나오다 멈춘 것 (앱을 바꾸면 iPhone이 풀기를 끔): 같은 방법으로 다시. 30초에 4번이면 JPEG
    const now = performance.now();
    midFails = [...midFails.filter((t) => now - t < 30000), now];
    if (midFails.length >= 4) h264Fails = 2;
  }
  connect();
}
// 영상 덩어리(00 00 01로 나뉨)를 조각으로 나눕니다
function nalus(d) {
  const at = [], out = [];
  for (let i = 0; i + 3 < d.length; i++) if (d[i] === 0 && d[i + 1] === 0 && d[i + 2] === 1) { at.push(i + 3); i += 2; }
  at.forEach((s, k) => {
    let e = k + 1 < at.length ? at[k + 1] - 3 : d.length;
    while (e > s && d[e - 1] === 0) e--;
    if (e > s) out.push(d.subarray(s, e));
  });
  return out;
}
// 풀린 영상을 화면에 옮기기. 브라우저가 그려 주지 않으면 (첫 장으로 확인) 색을 직접 계산해 그립니다.
let ownDraw = false;
async function readFrame(f) {
  const buf = new Uint8Array(f.allocationSize());
  const planes = await f.copyTo(buf);
  return { buf, planes, w: f.visibleRect.width, h: f.visibleRect.height, nv12: f.format === "NV12" };
}
function paintYuv({ buf, planes, w, h, nv12 }) {
  const img = ctx.createImageData(w, h), o = img.data;
  const [Y, U, V] = planes, step = nv12 ? 2 : 1;
  for (let y = 0, i = 0; y < h; y++) {
    const yo = Y.offset + y * Y.stride, uo = U.offset + (y >> 1) * U.stride, vo = nv12 ? uo + 1 : V.offset + (y >> 1) * V.stride;
    for (let x = 0; x < w; x++, i += 4) {
      const c = (x >> 1) * step, l = 1.164 * (buf[yo + x] - 16), u = buf[uo + c] - 128, v = buf[vo + c] - 128;
      o[i] = l + 1.793 * v; o[i + 1] = l - 0.213 * u - 0.533 * v; o[i + 2] = l + 2.112 * u; o[i + 3] = 255;
    }
  }
  if (cv.width === w && cv.height === h) ctx.putImageData(img, 0, 0);
}
// 밝기 평균과 퍼짐 (그림이 비었는지 알아보기)
function spread(n, at) {
  let a = 0, b = 0;
  for (let i = 0; i < n; i++) { const v = at(i); a += v; b += v * v; }
  a /= n;
  return [Math.round(a), Math.round(Math.sqrt(Math.max(0, b / n - a * a)))];
}
async function checkDraw(f, g) {
  try {
    const px = ctx.getImageData(0, 0, cv.width, cv.height).data, n = Math.floor(px.length / 4 / 97);
    const shown = spread(n, (i) => { const k = i * 97 * 4; return 0.213 * px[k] + 0.715 * px[k + 1] + 0.072 * px[k + 2]; });
    const r = await readFrame(f), y = r.planes[0];
    const real = spread(Math.floor(r.w * r.h / 97), (i) => { const k = i * 97; return 1.164 * (r.buf[y.offset + Math.floor(k / r.w) * y.stride + k % r.w] - 16); });
    const bad = Math.abs(shown[0] - real[0]) > 25 || Math.abs(shown[1] - real[1]) > 25;
    logPc(`그림 확인: 푼 영상 밝기 ${real}, 화면 밝기 ${shown} → ${bad ? "직접 그림" : "정상"}`);
    if (bad && g === gen) { ownDraw = true; paintYuv(r); }
  } catch (e) { logPc("그림 확인 실패: " + e); } finally { f.close(); }
}
function drawH264(d, g) {
  try {
    const all = nalus(d), type = (n) => n[0] & 31;
    const sps = all.find((n) => type(n) === 7), pps = all.find((n) => type(n) === 8); // 키프레임에만 있음
    const avcc = h264Fails === 1;
    if (sps && pps) {
      const codec = "avc1." + [1, 2, 3].map((i) => sps[i].toString(16).padStart(2, "0")).join("");
      const cfg = { codec, optimizeForLatency: true };
      if (avcc) cfg.description = new Uint8Array([1, sps[1], sps[2], sps[3], 255, 225, sps.length >> 8, sps.length & 255, ...sps, 1, pps.length >> 8, pps.length & 255, ...pps]);
      if (!dec) {
        logPc(`H.264 시작 ${codec} 방법 ${h264Fails} | ${navigator.userAgent}`);
        decOut = 0;
        dec = new VideoDecoder({
          output: async (f) => {
            try {
              if (g !== gen) return;
              clearTimeout(decWatch); decWatch = 0;
              const first = !decOut++;
              if (first) logPc(`첫 화면 ${f.format} ${f.displayWidth}x${f.displayHeight}`);
              if (ownDraw) paintYuv(await readFrame(f));
              else {
                ctx.drawImage(f, 0, 0, cv.width, cv.height);
                if (first) checkDraw(f.clone(), g);
              }
              drawn(g, "H.264");
            } catch (e) { h264Failed(g, "그리기: " + e); } finally { f.close(); }
          },
          error: (e) => h264Failed(g, "풀기: " + e),
        });
      }
      dec.configure(cfg);
    }
    if (!dec) return;
    // 그림 조각만 남깁니다 (avcC면 설정 조각은 description으로 따로 넘김)
    const keep = all.filter((n) => type(n) !== 9 && !(avcc && (type(n) === 7 || type(n) === 8)));
    const data = new Uint8Array(keep.reduce((s, n) => s + n.length + 4, 0));
    let o = 0;
    for (const n of keep) {
      new DataView(data.buffer).setUint32(o, avcc ? n.length : 1);
      data.set(n, o + 4);
      o += n.length + 4;
    }
    if (!decWatch) decWatch = setTimeout(() => h264Failed(g, "2.5초 동안 화면이 나오지 않음"), 2500);
    dec.decode(new EncodedVideoChunk({ type: sps ? "key" : "delta", timestamp: (decTs += 33333), data }));
  } catch (e) { h264Failed(g, "넣기: " + e); }
}
// 한 장을 다 그렸을 때
function drawn(g, codec) {
  if (g !== gen) return;
  frames++;
  if (codecNow !== codec) { codecNow = codec; $("#codecNow").textContent = ` 지금: ${codec}`; }
  if (statusBox.classList.contains("show")) hideStatus();
  send({ t: "ack" }); // 다음 장 보내도 됨
}

function connect() {
  const g = ++gen;
  closeDec();
  if (ws) { try { ws.onclose = null; ws.close(); } catch {} }
  showStatus("연결하는 중…", false);
  const m = qualityMsg();
  const qs = new URLSearchParams({ max_h: m.max_h, q: m.q, fps: m.fps, codec: useH264() ? "h264" : "jpeg" });
  ws = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws?${qs}`);
  ws.binaryType = "arraybuffer";
  ws.onopen = () => { showStatus("화면 기다리는 중…", false); if (winHeld) { winHeld = false; refreshKbd(); } };
  ws.onclose = () => { if (g === gen) showStatus("연결이 끊겼습니다.", true); };
  ws.onmessage = async (e) => {
    if (g !== gen) return;
    if (typeof e.data === "string") {
      let m; try { m = JSON.parse(e.data); } catch { return; }
      if (m.t === "hello") {
        cv.width = m.w; cv.height = m.h;
        screenEl.style.setProperty("--ar", `${m.w}/${m.h}`);
        layout();
      } else if (m.t === "ime") setIme(m.ko);
      else if (m.t === "cur") { cursor = m.x == null ? null : m; followCursor(); }
      else if (m.t === "stats") stats = m;
      else if (m.t === "pong") rtt = performance.now() - m.n;
      return;
    }
    const d = new Uint8Array(e.data);
    if (d[0] !== 0xff) { drawH264(d, g); return; }
    try {
      const bmp = await createImageBitmap(new Blob([e.data], { type: "image/jpeg" }));
      if (g === gen) ctx.drawImage(bmp, 0, 0, cv.width, cv.height);
      bmp.close && bmp.close();
      drawn(g, "JPEG");
    } catch { if (g === gen) send({ t: "ack" }); }
  };
}
$("#retry").onclick = connect;
document.addEventListener("visibilitychange", () => { if (!document.hidden && (!ws || ws.readyState > 1 || dec)) connect(); }); // H.264는 뒤로 갔다 오면 새로 시작

// ---------- PC 화면 배치 (확대·이동은 휴대폰에서만) ----------
let view = { z: 1, x: 0, y: 0 };
function baseRect() {
  const W = screenEl.clientWidth, H = screenEl.clientHeight;
  const vw = cv.width || 16, vh = cv.height || 9;
  const s = Math.min(W / vw, H / vh);
  return { w: vw * s, h: vh * s, left: (W - vw * s) / 2, top: (H - vh * s) / 2, W, H };
}
function layout() {
  const b = baseRect();
  view.z = Math.min(6, Math.max(1, view.z));
  const w = b.w * view.z, h = b.h * view.z;
  // 확대했을 때 화면 밖으로 너무 나가지 않게
  const maxX = Math.max(0, (w - b.W) / 2), maxY = Math.max(0, (h - b.H) / 2);
  view.x = w <= b.W ? 0 : Math.min(maxX, Math.max(-maxX, view.x));
  view.y = h <= b.H ? 0 : Math.min(maxY, Math.max(-maxY, view.y));
  cv.style.width = w + "px";
  cv.style.height = h + "px";
  cv.style.left = (b.W - w) / 2 + view.x + "px";
  cv.style.top = (b.H - h) / 2 + view.y + "px";
}
window.addEventListener("resize", () => setTimeout(layout, 60));

// 부분 확대: 버튼으로 배율, 확대 중에는 마우스 커서를 따라 화면이 움직입니다.
let cursor = null, follow = store.get("rd.follow", "1") === "1";
const ZOOMS = [1, 1.5, 2, 3, 4, 6];
function setZoom(z) {
  const b = baseRect(), old = view.z;
  // 지금 가운데 보이는 곳을 그대로 두고 배율만 바꿈
  view.x *= z / old; view.y *= z / old;
  view.z = z;
  layout();
  followCursor(true);
  zoomLabel();
  void b;
}
function zoomLabel() { $("#zlvl").textContent = (Math.round(view.z * 10) / 10) + "x"; }
$("#zin").onclick = () => setZoom(ZOOMS.find((z) => z > view.z + 0.01) ?? ZOOMS[ZOOMS.length - 1]);
$("#zout").onclick = () => setZoom([...ZOOMS].reverse().find((z) => z < view.z - 0.01) ?? 1);
$("#zlvl").onclick = () => setZoom(1);
$("#follow").checked = follow;
$("#follow").onchange = () => { follow = $("#follow").checked; store.set("rd.follow", follow ? "1" : "0"); followCursor(true); };
// 확대 버튼을 누르는 동안에는 버튼이 사라지지 않게
for (const id of ["#zin", "#zout", "#zlvl"]) $(id).addEventListener("click", () => showOverlay(true));
// 커서가 보이는 영역 가장자리(바깥 25%)로 가면 화면을 옮깁니다. center=true면 커서를 가운데로.
function followCursor(center) {
  if (!follow || !cursor || view.z <= 1.01) return;
  const b = baseRect(), w = b.w * view.z, h = b.h * view.z;
  const left = (b.W - w) / 2 + view.x, top = (b.H - h) / 2 + view.y;
  const px = left + cursor.x * w, py = top + cursor.y * h;
  const mx = b.W * 0.25, my = b.H * 0.25;
  if (center) { view.x += b.W / 2 - px; view.y += b.H / 2 - py; }
  else {
    if (px < mx) view.x += mx - px; else if (px > b.W - mx) view.x -= px - (b.W - mx);
    if (py < my) view.y += my - py; else if (py > b.H - my) view.y -= py - (b.H - my);
  }
  layout();
}

{
  let g = null, lastTap = 0;
  const dist = (a, b) => Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
  const mid = (a, b) => ({ x: (a.clientX + b.clientX) / 2, y: (a.clientY + b.clientY) / 2 });
  const onUi = (e) => e.target.closest && e.target.closest("#overlay button, #status");
  screenEl.addEventListener("touchstart", (e) => {
    if (onUi(e)) return; // 확대 버튼·다시 연결 버튼은 그대로 눌리게
    e.preventDefault();
    const t = e.touches;
    if (t.length === 1) {
      const now = performance.now();
      if (now - lastTap < 300) { view = { z: 1, x: 0, y: 0 }; layout(); zoomLabel(); }
      lastTap = now;
      g = { one: true, x: t[0].clientX, y: t[0].clientY, vx: view.x, vy: view.y, t0: now, moved: 0, multi: false };
    } else if (t.length === 2) {
      const m = mid(t[0], t[1]);
      g = { one: false, d0: dist(t[0], t[1]), mx: m.x, my: m.y, z0: view.z, vx: view.x, vy: view.y, multi: true };
    }
  }, { passive: false });
  screenEl.addEventListener("touchmove", (e) => {
    if (onUi(e)) return;
    e.preventDefault();
    const t = e.touches;
    if (!g) return;
    if (g.one && t.length === 1) {
      g.moved = Math.max(g.moved, Math.hypot(t[0].clientX - g.x, t[0].clientY - g.y));
      view.x = g.vx + t[0].clientX - g.x;
      view.y = g.vy + t[0].clientY - g.y;
    } else if (!g.one && t.length === 2) {
      const m = mid(t[0], t[1]);
      const z = Math.min(6, Math.max(1, g.z0 * dist(t[0], t[1]) / g.d0));
      const r = screenEl.getBoundingClientRect();
      const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
      const k = z / g.z0;
      view.z = z;
      view.x = m.x - cx - (g.mx - cx - g.vx) * k;
      view.y = m.y - cy - (g.my - cy - g.vy) * k;
    }
    layout();
  }, { passive: false });
  screenEl.addEventListener("touchend", (e) => {
    if (onUi(e)) return;
    if (e.touches.length === 0) {
      // 짧게 톡 = 설정·확대 버튼 보이기/숨기기
      if (g && g.one && !g.multi && g.moved < 10 && performance.now() - g.t0 < 300) showOverlay(!overlay.classList.contains("show"));
      g = null; zoomLabel();
    }
  });
}

// ---------- 터치패드 ----------
{
  const pad = $("#pad");
  let s = null, rx = 0, ry = 0, sx = 0, sy = 0, raf = 0;
  const flush = () => {
    raf = 0;
    const dx = Math.trunc(rx), dy = Math.trunc(ry);
    if (dx || dy) { send({ t: "rel", dx, dy }); rx -= dx; ry -= dy; }
    const wy = Math.trunc(sy / 10) * 10, wx = Math.trunc(sx / 10) * 10;
    if (wy || wx) { send({ t: "wheel", dy: wy, dx: wx }); sy -= wy; sx -= wx; }
  };
  const avg = (t) => { let x = 0, y = 0; for (const p of t) { x += p.clientX; y += p.clientY; } return { x: x / t.length, y: y / t.length }; };
  pad.addEventListener("touchstart", (e) => {
    e.preventDefault();
    pad.classList.add("active");
    const p = avg(e.touches);
    if (!s) s = { t0: performance.now(), max: 0, moved: 0 };
    s.max = Math.max(s.max, e.touches.length);
    s.n = e.touches.length; s.x = p.x; s.y = p.y; s.tl = performance.now();
  }, { passive: false });
  pad.addEventListener("touchmove", (e) => {
    e.preventDefault();
    if (!s) return;
    const p = avg(e.touches);
    if (e.touches.length !== s.n) { s.n = e.touches.length; s.x = p.x; s.y = p.y; return; }
    const dx = p.x - s.x, dy = p.y - s.y, now = performance.now();
    const dt = Math.max(1, now - s.tl);
    s.x = p.x; s.y = p.y; s.tl = now;
    s.moved += Math.hypot(dx, dy);
    if (s.n === 1) {
      // 빠르게 움직일수록 더 멀리 (노트북 터치패드처럼)
      const v = Math.hypot(dx, dy) / dt; // px/ms
      const gain = mouseGain() * (1 + Math.min(v, 3) * 0.9);
      rx += dx * gain; ry += dy * gain;
    } else if (s.n === 2) {
      // 손가락을 올리면 아래 내용이 보이도록 (휴대폰처럼)
      sy += dy * 4; sx -= dx * 4;
    }
    if (!raf) raf = requestAnimationFrame(flush);
  }, { passive: false });
  const end = (e) => {
    e.preventDefault();
    if (!s || e.touches.length > 0) { if (s) { s.n = e.touches.length; const p = avg(e.touches); s.x = p.x; s.y = p.y; } return; }
    pad.classList.remove("active");
    const quick = performance.now() - s.t0 < 250 && s.moved < 10;
    if (tapClick && quick) {
      const b = s.max >= 2 ? 2 : 0;
      send({ t: "down", b }); send({ t: "up", b });
    }
    s = null;
  };
  pad.addEventListener("touchend", end, { passive: false });
  pad.addEventListener("touchcancel", end, { passive: false });
  // PC 브라우저로 시험할 때: 마우스로 끌기 = 이동
  let md = null;
  pad.addEventListener("mousedown", (e) => { if (!fromTouch()) md = { x: e.clientX, y: e.clientY }; });
  window.addEventListener("mouseup", () => { md = null; });
  pad.addEventListener("mousemove", (e) => {
    if (!md) return;
    rx += (e.clientX - md.x) * mouseGain(); ry += (e.clientY - md.y) * mouseGain();
    md = { x: e.clientX, y: e.clientY };
    if (!raf) raf = requestAnimationFrame(flush);
  });
}

let lastTouchAt = 0;
document.addEventListener("touchstart", () => { lastTouchAt = performance.now(); }, { capture: true, passive: true });
document.addEventListener("touchend", () => { lastTouchAt = performance.now(); }, { capture: true, passive: true });
const fromTouch = () => performance.now() - lastTouchAt < 1000;

// 클릭 버튼: 누르고 있는 동안 버튼이 눌린 상태 → 누른 채 패드를 움직이면 드래그
function holdButton(el, b) {
  let down = false;
  const press = (e) => { if (e.type === "mousedown" && fromTouch()) return; e.preventDefault(); if (down) return; down = true; el.classList.add("down"); send({ t: "down", b }); };
  const release = (e) => { if (e && e.type === "mouseup" && fromTouch()) return; e && e.cancelable && e.preventDefault(); if (!down) return; down = false; el.classList.remove("down"); send({ t: "up", b }); };
  el.addEventListener("touchstart", press, { passive: false });
  el.addEventListener("touchend", release, { passive: false });
  el.addEventListener("touchcancel", release, { passive: false });
  el.addEventListener("mousedown", press);
  el.addEventListener("mouseup", release);
  el.addEventListener("mouseleave", () => release());
  el.addEventListener("contextmenu", (e) => e.preventDefault());
}
holdButton($("#lbtn"), 0);
holdButton($("#mbtn"), 1);
holdButton($("#rbtn"), 2);

// ---------- 버튼식 키보드 (아이폰 배치) ----------
// 누르는 즉시 PC에 그 키가 눌립니다. 한글은 PC의 한글 입력기로 들어갑니다.
// 키 글자는 PC의 한/영 상태를 따라 바뀝니다 (PC가 200ms마다 알려 줌).
// 글자 키를 꾹 누르면 아이폰처럼 위에 고를 것이 뜹니다 (a → A, ㄱ → ㄲ, ㅐ → ㅒ …).
const KO = { q: "ㅂ", w: "ㅈ", e: "ㄷ", r: "ㄱ", t: "ㅅ", y: "ㅛ", u: "ㅕ", i: "ㅑ", o: "ㅐ", p: "ㅔ", a: "ㅁ", s: "ㄴ", d: "ㅇ", f: "ㄹ", g: "ㅎ", h: "ㅗ", j: "ㅓ", k: "ㅏ", l: "ㅣ", z: "ㅋ", x: "ㅌ", c: "ㅊ", v: "ㅍ", b: "ㅠ", n: "ㅜ", m: "ㅡ" };
const KO_SHIFT = { q: "ㅃ", w: "ㅉ", e: "ㄸ", r: "ㄲ", t: "ㅆ", o: "ㅒ", p: "ㅖ" };
let imeKo = null;    // PC가 알려 준 한/영 상태 (null = 모름)
let localKo = false; // PC가 알려 주지 않을 때 휴대폰이 기억하는 값
const isKo = () => imeKo ?? localKo;
function setIme(v) { imeKo = v; refreshKbd(); }

const K = (k, o = {}) => ({ k, l: o.l ?? k, ...o });
const letters = (s) => [...s].map((c) => K(c, { letter: true }));
const chars = (s) => [...s].map((c) => K(c, { text: c }));
const SP = (g = 0.5) => K("", { spacer: true, g });
// 위쪽 기능키: PC 키보드처럼 (맨 윗줄 Esc F1~F12, 방향키는 오른쪽에 ㅗ 모양)
const fkey = (n) => K("F" + n, { c: "fn fk" });
const TOP = [
  [K("Escape", { l: "Esc", c: "fn fk" }), SP(0.3), ...[1, 2, 3, 4].map(fkey), SP(0.2), ...[5, 6, 7, 8].map(fkey), SP(0.2), ...[9, 10, 11, 12].map(fkey)],
  [K("Tab", { c: "fn" }), K("ctrl", { l: "Ctrl", mod: true, c: "fn" }), K("alt", { l: "Alt", mod: true, c: "fn" }), K("win", { l: "Win", c: "fn" }), K("PrintScreen", { l: "PrtSc", c: "fn" }),
    SP(0.5), SP(1), K("ArrowUp", { l: "↑", repeat: true }), SP(1)],
  [K("Delete", { l: "Del", c: "fn", repeat: true }), K("Home", { c: "fn" }), K("End", { c: "fn" }), K("PageUp", { l: "PgUp", c: "fn" }), K("PageDown", { l: "PgDn", c: "fn" }),
    SP(0.5), K("ArrowLeft", { l: "←", repeat: true }), K("ArrowDown", { l: "↓", repeat: true }), K("ArrowRight", { l: "→", repeat: true })],
];
const BS = K("Backspace", { l: "⌫", c: "fn w15", repeat: true });
const bottom = (layerKey, layerLabel) => [
  K(layerKey, { l: layerLabel, layer: true, c: "fn w15" }),
  K("HanEng", { l: "한/영", c: "fn w15 hanEng" }),
  K("Space", { l: "space", c: "fn w7", repeat: true }),
];
// Enter는 메신저 보내기 버튼처럼 키보드 밖(탭 줄 오른쪽)에 따로 있습니다 (⌫와 헷갈리지 않게)
bindKey($("#enterBtn"), K("Enter"), true);
const LAYERS = {
  abc: [
    ...TOP,
    letters("qwertyuiop"),
    [SP(), ...letters("asdfghjkl"), SP()],
    [K("shift", { l: "⇧", mod: true, c: "w15" }), SP(0.25), ...letters("zxcvbnm"), SP(0.25), BS],
    bottom("num", "123"),
  ],
  num: [
    ...TOP,
    chars("1234567890"),
    chars('-/:;()₩&@"'),
    [K("sym", { l: "#+=", layer: true, c: "fn w15" }), SP(0.25), ...chars(".,?!'"), SP(0.25), BS],
    bottom("abc", "abc"),
  ],
  sym: [
    ...TOP,
    chars("[]{}#%^*+="),
    chars("_\\|~<>$€£•"),
    [K("num", { l: "123", layer: true, c: "fn w15" }), SP(0.25), ...chars(".,?!`"), SP(0.25), BS],
    bottom("abc", "abc"),
  ],
};
let layer = "abc";
const mods = { shift: 0, ctrl: 0, alt: 0 }; // 0 꺼짐, 1 다음 키 한 번, 2 고정
const modTapAt = {};
let winHeld = false; // PC에서 Win 키가 눌린 채인지
let keyEls = [];

function letterLabel(l, shift) {
  if (isKo()) return shift ? KO_SHIFT[l] || KO[l] : KO[l];
  return shift ? l.toUpperCase() : l;
}
function keyText(key) {
  if (key.letter) return letterLabel(key.l, mods.shift > 0);
  if (key.k === "HanEng") return isKo() ? "한 → 영" : "영 → 한";
  return key.l;
}
// 상태만 그 자리에서 바꿉니다 (다시 그리면 iPhone이 같은 자리에 가짜 클릭을 보냄)
function refreshKbd() {
  for (const [b, key] of keyEls) {
    if (key.spacer) continue;
    b.textContent = keyText(key);
    if (key.k === "win") b.classList.toggle("on", winHeld);
    else if (key.mod) { b.classList.toggle("on", mods[key.k] === 1); b.classList.toggle("lock", mods[key.k] === 2); }
  }
}
function renderKbd() {
  const kb = $("#kbd");
  kb.innerHTML = "";
  keyEls = [];
  for (const row of LAYERS[layer]) {
    const r = document.createElement("div");
    r.className = TOP.includes(row) ? "krow top" : "krow"; // 기능키 줄은 조금 낮게
    for (const key of row) {
      const b = document.createElement(key.spacer ? "div" : "button");
      b.className = key.spacer ? "k spacer" : "k " + (key.c || "") + (key.mod ? " mod" : "");
      if (key.spacer) b.style.flexGrow = key.g;
      else bindKey(b, key);
      keyEls.push([b, key]);
      r.appendChild(b);
    }
    kb.appendChild(r);
  }
  refreshKbd();
  setTimeout(layout, 0);
}

function activeMods(except) {
  return Object.keys(mods).filter((m) => mods[m] && m !== except);
}
function afterKey() {
  let changed = false;
  for (const m of Object.keys(mods)) if (mods[m] === 1) { mods[m] = 0; changed = true; }
  if (winHeld) { send({ t: "keyup", k: "Win" }); winHeld = false; changed = true; }
  if (changed) refreshKbd();
}
function sendLetter(key, shift) {
  const m = activeMods("shift");
  if (shift) m.push("shift");
  send({ t: "key", k: key.k, mods: m });
  afterKey();
}

function pressKey(key) {
  if (key.layer) { layer = key.k; renderKbd(); return; }
  if (key.k === "win") {
    // 실제 키보드처럼: 톡 = PC에서 Win을 누른 채로 (불 켜짐). 다음 키를 누르면 Win+그 키 후 Win을 뗌.
    // 다른 키 없이 한 번 더 톡 = Win을 뗌 → 시작 메뉴.
    send({ t: winHeld ? "keyup" : "keydown", k: "Win" });
    winHeld = !winHeld;
    refreshKbd();
    return;
  }
  if (key.mod) {
    const now = performance.now(), m = key.k;
    if (mods[m] === 0) mods[m] = 1;
    else if (mods[m] === 1 && now - (modTapAt[m] || 0) < 400) mods[m] = 2; // 빠르게 두 번 = 고정
    else mods[m] = 0;
    modTapAt[m] = now;
    refreshKbd();
    return;
  }
  if (key.k === "HanEng") {
    send({ t: "key", k: "HanEng", mods: [] });
    // 바로 바꿔 보이고, PC가 실제 상태를 알려 주면 그 값으로 맞춥니다
    if (imeKo == null) localKo = !localKo; else imeKo = !imeKo;
    refreshKbd();
    return;
  }
  if (key.text) {
    // 기호·숫자는 글자 그대로 보냅니다 (Ctrl 등을 같이 누를 때만 키로)
    const m = activeMods();
    if (m.length) send({ t: "key", k: key.text, mods: m });
    else send({ t: "text", s: key.text });
    afterKey();
    return;
  }
  send({ t: "key", k: key.k, mods: [...new Set([...(key.combo || []), ...activeMods()])] });
  afterKey();
}

// 꾹 눌렀을 때 위에 뜨는 고르기 창
let pop = null;
function altOptions(key) {
  const l = key.l;
  if (isKo()) return KO_SHIFT[l] ? [{ t: KO[l], shift: false }, { t: KO_SHIFT[l], shift: true }] : [];
  return [{ t: l, shift: false }, { t: l.toUpperCase(), shift: true }];
}
function openPop(el, opts) {
  const r = el.getBoundingClientRect();
  const box = document.createElement("div");
  box.className = "kpop";
  const items = opts.map((o) => { const s = document.createElement("span"); s.textContent = o.t; box.appendChild(s); return s; });
  document.body.appendChild(box);
  const w = box.offsetWidth;
  box.style.left = Math.max(4, Math.min(innerWidth - w - 4, r.left + r.width / 2 - w / 2)) + "px";
  box.style.top = Math.max(4, r.top - box.offsetHeight - 6) + "px";
  pop = { box, items, opts, sel: opts.length - 1 }; // 처음엔 바뀐 글자(대문자·쌍자음)가 골라져 있음
  markPop();
}
function markPop() { pop.items.forEach((s, i) => s.classList.toggle("sel", i === pop.sel)); }
function movePop(x) {
  if (!pop) return;
  let best = pop.sel, bd = 1e9;
  pop.items.forEach((s, i) => { const r = s.getBoundingClientRect(); const d = Math.abs(x - (r.left + r.width / 2)); if (d < bd) { bd = d; best = i; } });
  if (best !== pop.sel) { pop.sel = best; markPop(); }
}
function closePop() { const p = pop; pop = null; if (p) p.box.remove(); return p ? p.opts[p.sel] : null; }

// 키 한 번 누름. 손가락마다 따로 만들어서, 여러 손가락이 겹쳐도 글자가 빠지지 않습니다.
function keyPress(el, key) {
  let t1 = 0, t2 = 0, myPop = false, done = false;
  el._down = (el._down || 0) + 1;
  el.classList.add("down");
  if (key.letter) {
    // 글자는 손을 뗄 때 보냅니다. 꾹 누르면 고르기 창.
    t1 = setTimeout(() => { const o = altOptions(key); if (o.length > 1) { closePop(); openPop(el, o); myPop = true; } }, 400);
  } else {
    pressKey(key);
    if (key.repeat) t1 = setTimeout(() => { t2 = setInterval(() => pressKey(key), 70); }, 450);
  }
  const clear = () => {
    done = true;
    clearTimeout(t1); clearInterval(t2);
    el._down = Math.max(0, el._down - 1);
    if (!el._down) el.classList.remove("down");
  };
  return {
    move(x) { if (myPop && pop) movePop(x); },
    end() {
      if (done) return;
      clear();
      if (!key.letter) return;
      if (myPop && pop) { const c = closePop(); if (c) sendLetter(key, c.shift); }
      else sendLetter(key, mods.shift > 0);
    },
    cancel() { if (done) return; clear(); if (myPop) closePop(); },
  };
}

// 키 사이 틈이나 빈칸을 눌러도 가장 가까운 키가 눌립니다 (아이폰 키보드처럼).
function nearestKey(x, y) {
  let best = null, bd = Infinity;
  for (const [b, key] of keyEls) {
    if (key.spacer) continue;
    const r = b.getBoundingClientRect();
    const dx = Math.max(r.left - x, 0, x - r.right), dy = Math.max(r.top - y, 0, y - r.bottom);
    const d = dx * dx + dy * dy;
    if (d < bd) { bd = d; best = [b, key]; }
  }
  return bd <= 40 * 40 ? best : null;
}
{
  const kb = $("#kbd"), presses = new Map(); // 손가락 번호 → 누름
  kb.addEventListener("touchstart", (e) => {
    e.preventDefault();
    for (const t of e.changedTouches) {
      const hit = nearestKey(t.clientX, t.clientY);
      presses.get(t.identifier)?.cancel();
      if (hit) presses.set(t.identifier, keyPress(hit[0], hit[1]));
    }
  }, { passive: false });
  kb.addEventListener("touchmove", (e) => {
    e.preventDefault();
    for (const t of e.changedTouches) presses.get(t.identifier)?.move(t.clientX);
  }, { passive: false });
  const fin = (how) => (e) => {
    if (e.cancelable) e.preventDefault();
    for (const t of e.changedTouches) { presses.get(t.identifier)?.[how](); presses.delete(t.identifier); }
  };
  kb.addEventListener("touchend", fin("end"), { passive: false });
  kb.addEventListener("touchcancel", fin("cancel"), { passive: false });
}

// 마우스로 누를 때 (PC 브라우저에서 시험할 때). touch = true면 그 버튼 하나만의 터치도 받습니다 (Enter 버튼).
function bindKey(el, key, touch) {
  let cur = null;
  const start = (e) => {
    if (e.type === "mousedown" && fromTouch()) return; // 터치 뒤에 오는 가짜 마우스 이벤트
    e.preventDefault();
    cur?.cancel();
    cur = keyPress(el, key);
  };
  const end = (e) => {
    if (e && e.type === "mouseup" && fromTouch()) return;
    if (e && e.cancelable) e.preventDefault();
    cur?.end(); cur = null;
  };
  if (touch) {
    el.addEventListener("touchstart", start, { passive: false });
    el.addEventListener("touchend", end, { passive: false });
    el.addEventListener("touchcancel", () => { cur?.cancel(); cur = null; });
  }
  el.addEventListener("mousedown", start);
  el.addEventListener("mousemove", (e) => cur?.move(e.clientX));
  el.addEventListener("mouseup", end);
  el.addEventListener("mouseleave", () => { if (!pop) { cur?.cancel(); cur = null; } });
}
renderKbd();
showTab(store.get("rd.tab", "mouse"));

// ---------- 숫자 표시 ----------
let lastFrames = 0;
setInterval(() => {
  send({ t: "ping", n: performance.now() });
  const shown = frames - lastFrames;
  lastFrames = frames;
  $("#hud").textContent = `${codecNow} ${cv.width}x${cv.height} · ${shown}장/초 · ${stats.kbps ?? "-"}kbps · 왕복 ${rtt == null ? "-" : Math.round(rtt) + "ms"}`;
}, 1000);

layout();
connect();
