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
const cv = $("#v"), ctx = cv.getContext("2d"), vg = $("#vg"), screenEl = $("#screen");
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

// 화면을 톡 치면 설정·확대 버튼이 3초, 숫자는 10초 동안 보입니다 (숫자는 마우스를 움직이면서 볼 수 있게 더 오래)
const overlay = $("#overlay");
let overlayTimer = 0, hudTimer = 0;
function showOverlay(on) {
  clearTimeout(overlayTimer);
  overlay.classList.toggle("show", on);
  if (!on) return;
  overlayTimer = setTimeout(() => overlay.classList.remove("show"), 3000);
  clearTimeout(hudTimer);
  $("#hud").classList.add("show");
  hudTimer = setTimeout(() => $("#hud").classList.remove("show"), 10000);
}
const sheet = $("#sheet");
$("#gear").onclick = () => { sheet.hidden = false; showOverlay(false); };
$("#sheetClose").onclick = () => { sheet.hidden = true; };
sheet.addEventListener("click", (e) => { if (e.target === sheet) sheet.hidden = true; });

// ---------- 연결 ----------
let ws = null, gen = 0, stats = {}, rtt = null, statsAt = -1e9;
function showStatus(text, retry) { statusText.textContent = text; $("#retry").hidden = !retry; statusBox.classList.add("show"); }
function hideStatus() { statusBox.classList.remove("show"); }
function send(m) { if (ws && ws.readyState === 1) ws.send(JSON.stringify(m)); }

// ---------- H.264 풀기 ----------
// 한 장도 못 그리면 다음 방법으로: 0 = Annex B 형식 (iOS 16은 이것만 됨), 1 = avcC 형식, 2 = JPEG
let h264Fails = 0, decOut = 0, painted = 0, midFails = [], dec = null, decTs = 0, decWatch = 0, codecNow = "";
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
// 그래픽 장치(WebGL)로 색을 계산해 #vg에 그립니다. 안 되면 null을 돌려주고, 아래 paintFrame이 CPU로 그립니다.
let glr; // undefined = 아직, null = 안 됨
vg.addEventListener("webglcontextlost", (e) => { e.preventDefault(); glr = null; });
vg.addEventListener("webglcontextrestored", () => { glr = undefined; });
function initGl() {
  const gl = vg.getContext("webgl", { alpha: false, antialias: false, depth: false });
  if (!gl) return null;
  const pr = gl.createProgram();
  for (const [type, src] of [
    [gl.VERTEX_SHADER, "attribute vec2 p; varying vec2 t; void main() { t = vec2(p.x + 1.0, 1.0 - p.y) * 0.5; gl_Position = vec4(p, 0.0, 1.0); }"],
    [gl.FRAGMENT_SHADER, `precision highp float; varying vec2 t; uniform sampler2D y, u, v; uniform vec2 s; uniform bool nv12, full;
      void main() {
        float l = texture2D(y, vec2(t.x * s.x, t.y)).r; vec2 c = vec2(t.x * s.y, t.y);
        vec2 q = (nv12 ? texture2D(u, c).ra : vec2(texture2D(u, c).r, texture2D(v, c).r)) - 128.0 / 255.0;
        if (!full) { l = (l - 16.0 / 255.0) * 255.0 / 219.0; q *= 255.0 / 224.0; }
        gl_FragColor = vec4(l + 1.5748 * q.y, l - 0.1873 * q.x - 0.4681 * q.y, l + 1.8556 * q.x, 1.0);
      }`],
  ]) {
    const sh = gl.createShader(type);
    gl.shaderSource(sh, src); gl.compileShader(sh); gl.attachShader(pr, sh);
  }
  gl.linkProgram(pr);
  if (!gl.getProgramParameter(pr, gl.LINK_STATUS)) return null;
  gl.useProgram(pr);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
  const at = gl.getAttribLocation(pr, "p");
  gl.enableVertexAttribArray(at); gl.vertexAttribPointer(at, 2, gl.FLOAT, false, 0, 0);
  gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  const loc = (n) => gl.getUniformLocation(pr, n);
  ["y", "u", "v"].forEach((n, i) => {
    gl.activeTexture(gl.TEXTURE0 + i); gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
    for (const [k, v] of [["MIN_FILTER", "LINEAR"], ["MAG_FILTER", "LINEAR"], ["WRAP_S", "CLAMP_TO_EDGE"], ["WRAP_T", "CLAMP_TO_EDGE"]]) gl.texParameteri(gl.TEXTURE_2D, gl["TEXTURE_" + k], gl[v]);
    gl.uniform1i(loc(n), i);
  });
  return { gl, s: loc("s"), nv12: loc("nv12"), full: loc("full"), checked: false };
}
function paintGl(buf, planes, w, h, nv12) {
  if (glr === undefined) { try { glr = initGl(); } catch { glr = null; } if (!glr) logPc("WebGL 안 됨 → CPU로 그림"); }
  if (!glr) return false;
  const { gl } = glr;
  if (gl.isContextLost()) return false;
  if (vg.width !== w || vg.height !== h) { vg.width = w; vg.height = h; }
  gl.viewport(0, 0, w, h);
  planes.forEach(({ offset, stride }, i) => {
    const rows = i ? h >> 1 : h, two = i && nv12, f = two ? gl.LUMINANCE_ALPHA : gl.LUMINANCE;
    gl.activeTexture(gl.TEXTURE0 + i);
    gl.texImage2D(gl.TEXTURE_2D, 0, f, two ? stride >> 1 : stride, rows, 0, f, gl.UNSIGNED_BYTE, buf.subarray(offset, offset + stride * rows));
  });
  gl.uniform2f(glr.s, w / planes[0].stride, (nv12 ? w : w / 2) / planes[1].stride);
  gl.uniform1i(glr.nv12, nv12 ? 1 : 0); gl.uniform1i(glr.full, fullRange ? 1 : 0);
  gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  if (!glr.checked) {
    // 첫 장만: 가운데 몇 줄을 읽어 원래 밝기와 맞는지 봅니다. 다르면 CPU로.
    const px = new Uint8Array(w * 8 * 4), top = h / 2 - 4; let a = 0, b = 0;
    gl.readPixels(0, h - top - 8, w, 8, gl.RGBA, gl.UNSIGNED_BYTE, px);
    for (let y = 0; y < 8; y++) for (let x = 0; x < w; x++) {
      const k = ((7 - y) * w + x) * 4, l = buf[planes[0].offset + (top + y) * planes[0].stride + x];
      a += 0.2126 * px[k] + 0.7152 * px[k + 1] + 0.0722 * px[k + 2];
      b += fullRange ? l : (l - 16) * 1.164;
    }
    const err = gl.getError(), off = Math.abs(a - b) / (w * 8);
    logPc(`WebGL 확인: 밝기 차이 ${off.toFixed(1)}, 오류 ${err}`);
    if (err || off > 12) { glr = null; return false; }
    glr.checked = true;
  }
  vg.hidden = false;
  return true;
}

// 풀린 영상을 화면에 옮기기: 화소를 꺼내 색을 직접 계산합니다.
// (ctx.drawImage(영상)은 iOS 16에서 까맣게 나옵니다. 밝기 범위도 맞지 않습니다.)
let yuvImg = null, fullRange = false, copyMs = 0;
async function paintFrame(f, isLatest) {
  const buf = new Uint8Array(f.allocationSize());
  const { width: w, height: h } = f.visibleRect, nv12 = f.format === "NV12";
  if (!nv12 && f.format !== "I420") throw new Error("모르는 형식 " + f.format);
  const t = performance.now(), planes = await f.copyTo(buf), [Y, U, V] = planes;
  copyMs = performance.now() - t;
  if (!isLatest() || cv.width !== w || cv.height !== h) return buf;
  // 밝기가 16~235(제한)인지 0~255(전체)인지 화소로 알아봅니다: 제한이면 아주 밝거나 어두운 값이 거의 없습니다.
  if (!fullRange) {
    let out = 0, all = 0;
    for (let i = 0; i < w * h; i += 499, all++) { const v = buf[Y.offset + i]; if (v < 8 || v > 245) out++; }
    fullRange = out > all * 0.02;
  }
  if (paintGl(buf, planes, w, h, nv12)) return buf;
  if (!yuvImg || yuvImg.width !== w || yuvImg.height !== h) yuvImg = ctx.createImageData(w, h);
  const [k0, kl, rv, gu, gv, bu] = fullRange ? [0, 256, 403, 48, 120, 475] : [16, 298, 459, 55, 136, 541]; // BT.709 x 256
  const o = yuvImg.data, step = nv12 ? 2 : 1;
  for (let y = 0, i = 0; y < h; y++) {
    let yo = Y.offset + y * Y.stride, uo = U.offset + (y >> 1) * U.stride, vo = nv12 ? uo + 1 : V.offset + (y >> 1) * V.stride;
    for (let x = 0; x < w; x += 2, uo += step, vo += step) {
      const u = buf[uo] - 128, v = buf[vo] - 128;
      const r = rv * v + 128, g = 128 - gu * u - gv * v, b = bu * u + 128;
      for (let k = 0; k < 2; k++, i += 4) {
        const l = kl * (buf[yo++] - k0);
        o[i] = (l + r) >> 8; o[i + 1] = (l + g) >> 8; o[i + 2] = (l + b) >> 8; o[i + 3] = 255;
      }
    }
  }
  ctx.putImageData(yuvImg, 0, 0);
  vg.hidden = true;
  return buf;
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
        decOut = painted = 0; fullRange = false;
        dec = new VideoDecoder({
          output: async (f) => {
            try {
              if (g !== gen) return;
              clearTimeout(decWatch); decWatch = 0;
              const n = ++decOut, t = performance.now(), info = `${f.format} ${f.displayWidth}x${f.displayHeight}`;
              const buf = await paintFrame(f, () => g === gen && n > painted && (painted = n));
              if (n === 1 || n === 2 || n === 10) { // 까만 화면인지 나중에 알 수 있게 몇 장만 기록
                let sum = 0, c = 0;
                for (let i = 0; i < cv.width * cv.height; i += 997) { sum += buf[i]; c++; }
                logPc(`${n}번째 화면 ${info}, 밝기 ${Math.round(sum / c)} ${fullRange ? "전체" : "제한"} 범위, 화소 꺼내기 ${Math.round(copyMs)}ms, 모두 ${Math.round(performance.now() - t)}ms`);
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
      else if (m.t === "stats") { stats = m; statsAt = performance.now(); drawHud(); }
      else if (m.t === "pong") rtt = performance.now() - m.n;
      return;
    }
    const d = new Uint8Array(e.data);
    if (d[0] !== 0xff) { drawH264(d, g); return; }
    try {
      const bmp = await createImageBitmap(new Blob([e.data], { type: "image/jpeg" }));
      if (g === gen) { ctx.drawImage(bmp, 0, 0, cv.width, cv.height); vg.hidden = true; }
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
  for (const { style } of [cv, vg]) {
    style.width = w + "px";
    style.height = h + "px";
    style.left = (b.W - w) / 2 + view.x + "px";
    style.top = (b.H - h) / 2 + view.y + "px";
  }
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
// 패드 위의 손가락만 셉니다 (targetTouches). 클릭 버튼을 누른 손가락까지 세면 드래그가 스크롤이 됩니다.
let padMove, padFlush, padBusy;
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
  padFlush = () => { if (raf) { cancelAnimationFrame(raf); flush(); } };
  padBusy = () => !!s;
  padMove = (dx, dy, dt) => {
    // 빠르게 움직일수록 더 멀리 (노트북 터치패드처럼)
    const v = Math.hypot(dx, dy) / dt; // px/ms
    const gain = mouseGain() * (1 + Math.min(v, 3) * 0.9);
    rx += dx * gain; ry += dy * gain;
    if (!raf) raf = requestAnimationFrame(flush);
  };
  const avg = (t) => { let x = 0, y = 0; for (const p of t) { x += p.clientX; y += p.clientY; } return { x: x / t.length, y: y / t.length }; };
  pad.addEventListener("touchstart", (e) => {
    e.preventDefault();
    pad.classList.add("active");
    const p = avg(e.targetTouches);
    if (!s) s = { t0: performance.now(), max: 0, moved: 0 };
    s.max = Math.max(s.max, e.targetTouches.length);
    s.n = e.targetTouches.length; s.x = p.x; s.y = p.y; s.tl = performance.now();
  }, { passive: false });
  pad.addEventListener("touchmove", (e) => {
    e.preventDefault();
    if (!s) return;
    const p = avg(e.targetTouches);
    if (e.targetTouches.length !== s.n) { s.n = e.targetTouches.length; s.x = p.x; s.y = p.y; return; }
    const dx = p.x - s.x, dy = p.y - s.y, now = performance.now();
    const dt = Math.max(1, now - s.tl);
    s.x = p.x; s.y = p.y; s.tl = now;
    s.moved += Math.hypot(dx, dy);
    if (s.n === 1) {
      padMove(dx, dy, dt);
    } else if (s.n === 2) {
      // 손가락을 올리면 아래 내용이 보이도록 (휴대폰처럼)
      sy += dy * 4; sx -= dx * 4;
    }
    if (!raf) raf = requestAnimationFrame(flush);
  }, { passive: false });
  const end = (e) => {
    e.preventDefault();
    if (!s || e.targetTouches.length > 0) { if (s) { s.n = e.targetTouches.length; const p = avg(e.targetTouches); s.x = p.x; s.y = p.y; } return; }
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

// 클릭 버튼: 누르고 있는 동안 버튼이 눌린 상태 → 누른 채 패드를 움직이면 드래그.
// 한 손으로는 버튼을 누른 채 그대로 밀어도 드래그됩니다 (살짝 흔들린 것은 무시).
function holdButton(el, b) {
  let down = false;
  const press = (e) => { if (e.type === "mousedown" && fromTouch()) return; e.preventDefault(); if (down) return; down = true; el.classList.add("down"); padFlush(); send({ t: "down", b }); };
  const release = (e) => { if (e && e.type === "mouseup" && fromTouch()) return; e && e.cancelable && e.preventDefault(); if (!down) return; down = false; el.classList.remove("down"); padFlush(); send({ t: "up", b }); };
  let m = null;
  el.addEventListener("touchstart", press, { passive: false });
  el.addEventListener("touchstart", (e) => { const p = e.targetTouches[0]; m = { x: p.clientX, y: p.clientY, t: performance.now(), drag: false }; }, { passive: true });
  el.addEventListener("touchmove", (e) => {
    e.preventDefault();
    const p = e.targetTouches[0], now = performance.now();
    if (!m || !p) return;
    const dx = p.clientX - m.x, dy = p.clientY - m.y;
    if (!m.drag && Math.hypot(dx, dy) < 12) return;
    if (m.drag && !padBusy()) padMove(dx, dy, Math.max(1, now - m.t));
    m = { x: p.clientX, y: p.clientY, t: now, drag: true };
  }, { passive: false });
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
function drawHud() {
  // 제때 처리한 차례 / 설정한 장. PC 화면이 멈춰 보낼 것이 없는 차례도 셉니다. 느려서 밀릴 때만 줄어듭니다. 소식이 끊기면 "-".
  const fps = performance.now() - statsAt < 3000 ? Math.min(stats.keep, +fSel.value) : "-";
  const shown = `${fps}/${fSel.value}장/초`;
  $("#hud").textContent = `${codecNow} ${cv.width}x${cv.height} · ${shown} · ${stats.kbps ?? "-"}kbps · 왕복 ${rtt == null ? "-" : Math.round(rtt) + "ms"}`;
}
setInterval(() => { send({ t: "ping", n: performance.now() }); drawHud(); }, 1000);

layout();
connect();
