# RemoteDesk 설계 문서

휴대폰 브라우저에서 내 Windows PC 화면을 보고, 터치·키보드·마우스로 조작하는 프로그램입니다.

> **2026-11-29 변경: WebRTC → WebSocket.** 첫 iPhone 시험에서 iPhone 브라우저가 WebRTC 연결 후보로
> Tailscale 주소를 내놓지 않고 `.local`(mDNS) 이름만 보내서, PC로 연결 시도가 한 번도 오지 않았습니다
> (기록 파일로 확인. 비슷한 보고: [Tailscale 포럼](https://forum.tailscale.com/t/mdns-over-tailscale-network/221)).
> 페이지 열기 같은 보통 연결은 Tailscale로 잘 되므로, 영상·입력을 **같은 웹 연결(WebSocket)** 로 보내도록 바꿨습니다.
> 사용자 결정: "H.264 + https, 안 되면 사진(JPEG)". 아래 표와 9장이 현재 상태이고, 2~5장의 WebRTC 설명은 처음 계획으로 남겨 둡니다.

## 1. 정한 것 (사용자 결정, 2026-11-29)

| 항목 | 결정 |
|---|---|
| 연결 | **Tailscale** (PC·휴대폰에 앱 설치 + 같은 계정 로그인) |
| 화면·입력 전송 | ~~WebRTC~~ → **WebSocket** (Tailscale 위). https면 H.264(휴대폰 WebCodecs로 풂), 아니면 사진(JPEG) |
| PC 프로그램 | **처음부터 Tauri 앱** (Rust) |
| 휴대폰 | 앱 없이 **브라우저 화면** (iPhone + DuckDuckGo 기준으로 시험) |
| 폴더 | `D:\Claude\RemoteDesk` |

왜 이렇게 했는지 (짧게):
- Tailscale은 "길"입니다. 내 계정 기기끼리만 닿고, 공유기 뒤에 있어도 연결해 줍니다. 기기 주소(100.x)는 기기마다 암호 열쇠로 묶여 있어 다른 기기가 흉내 낼 수 없습니다. 그래서 인터넷에 중계 서버를 따로 둘 필요가 없습니다.
- WebRTC는 "그 길로 영상을 보내는 방법"입니다. 영상 압축, 끊김·지연 조절을 해 주고, 입력도 같은 연결로 바로 보냅니다.
- 겹치는 부분은 암호화가 두 번(WireGuard + WebRTC) 되는 것 정도입니다. 부담 크기는 아직 재 보지 않았고, 첫 버전에서 잽니다.
- 무료 범위: Tailscale 개인 요금제는 무료이고 비상업용입니다 ([Tailscale 요금 FAQ](https://tailscale.com/kb/1251/pricing-faq), [2026-04 요금 변경 글](https://tailscale.com/blog/pricing-v4)). 회사 업무용으로 나눠 줄 때는 유료 요금제가 필요할 수 있습니다.

## 2. 전체 구조

```
[iPhone 브라우저]                         [Windows PC: RemoteDesk 앱 (Tauri)]
  phone 페이지 (HTML/JS)                    Rust
   ├─ <video> 화면 표시     ◀── WebRTC 영상 ──  화면 캡처 → H.264 압축
   ├─ 터치/키 → 데이터채널 ──── WebRTC 데이터 ─▶  입력 넣기 (SendInput)
   └─ 연결 시작 (HTTP)     ──── 100.x:포트 ───▶  작은 웹서버 (Tailscale 주소에만 열림)
                                                ├─ 기기 확인 (tailscale status)
                                                └─ PC 창: 허락한 기기 목록, QR
```

모든 것이 PC의 Tailscale 주소(100.x)로만 오갑니다. 인터넷 서버는 쓰지 않습니다.

## 3. 기기 허락 (MakerHub `server/remote.mjs` 방식 그대로)

1. 웹서버는 **Tailscale 주소에만** 엽니다 (공유기 안 다른 기기·인터넷에서는 닿지 않음).
2. 요청이 온 주소를 `tailscale status --json`의 기기 목록과 맞춰 **어느 기기인지** 알아봅니다. 내 계정 기기가 아니면 거절합니다.
3. PC 창에서 **체크한 기기만** 들어옵니다. 처음에는 PC 창의 **5분짜리 일회용 QR**을 휴대폰으로 찍으면 그 기기가 자동으로 체크됩니다.
4. 쿠키·비밀번호는 쓰지 않습니다 (DuckDuckGo가 저장소를 지워도 다시 할 일 없음).
5. WebRTC 연결도 Tailscale 주소로만 맺도록 막습니다 (다른 네트워크 카드 주소는 후보로 내놓지 않음).
6. 누가 연결 중이면 PC 화면에 표시하고, PC 창에서 바로 끊을 수 있게 합니다.

## 4. 화면 전송

| 단계 | 첫 버전 | 나중에 |
|---|---|---|
| 캡처 | DXGI Desktop Duplication (주 모니터 1개). 노란 테두리 없음 | 모니터 고르기, 마우스 커서 합성 |
| 크기 | 가로 1280으로 줄여서 시작 | 휴대폰 화면·회선에 맞춰 자동 조절 |
| 압축 | H.264 소프트웨어 압축(openh264) | 그래픽카드 압축(Media Foundation) |
| 전송 | webrtc-rs (Rust만으로 된 WebRTC) | 화면 변화 없을 때 프레임 줄이기 |

H.264를 고른 이유: iPhone 브라우저가 확실히 받아서 재생하는 형식입니다.

## 5. 입력

휴대폰 → 데이터 채널로 짧은 JSON을 보냅니다. PC는 Windows `SendInput`으로 넣습니다.

- 한 손가락 탭 = 왼쪽 클릭, 길게 누르기 = 오른쪽 클릭, 끌기 = 드래그
- 두 손가락 = 스크롤, 벌리기 = 확대해서 보기 (확대는 휴대폰 화면에서만)
- 키보드 버튼 → 휴대폰 키보드 열기, 글자는 그대로 입력(한글 포함)
- 특수키 줄: Esc, Tab, Ctrl, Alt, Win, 방향키, Ctrl+C/V 등

좌표는 0~1 비율로 보내서 화면 크기가 달라도 맞습니다.

알려진 한계 (일반 프로그램 공통):
- 잠금 화면, Ctrl+Alt+Del, UAC 확인 창은 누를 수 없습니다.
- 관리자 권한으로 실행된 창을 조작하려면 RemoteDesk도 관리자로 실행해야 합니다.

## 6. 아직 모르는 것 (첫 시험에서 확인)

- **iPhone 브라우저가 http(https 아님) 페이지에서 WebRTC 받기를 허락하는지**, 그리고 카메라 권한 없이 연결 후보를 내놓는지. 안 되면 순서대로: ① PC 앱 안에 작은 STUN을 Tailscale 주소로 띄우기 ② Tailscale 인증서(`tailscale cert`)로 https 쓰기.
- 소프트웨어 압축으로 이 PC에서 몇 프레임이 나오는지, 지연이 얼마인지 (재서 기록합니다).
- 이중 암호화 부담 (CPU 사용량을 재서 기록합니다).

## 7. 첫 버전 범위

1. PC 앱 창: Tailscale 상태, 서버 켜기/끄기, 허락한 기기 목록(체크), 5분 QR
2. 휴대폰 페이지: 연결 → PC 화면 보기
3. 탭/끌기/스크롤, 글자 입력, 특수키 몇 개
4. 잰 값: 프레임 수, 지연, CPU 사용량

첫 버전에 안 넣는 것: 소리, 파일 보내기, 여러 모니터, 그래픽카드 압축, 설치 파일.

## 8. 폴더 구조 (예정)

```
RemoteDesk/
  docs/DESIGN.md        이 문서
  src-tauri/            PC 앱 (Rust)
    src/capture.rs      화면 캡처
    src/encode.rs       H.264 압축
    src/rtc.rs          WebRTC
    src/input.rs        SendInput
    src/access.rs       Tailscale 기기 확인·허락·QR
    src/web.rs          Tailscale 주소 웹서버
  ui/                   PC 앱 창 (HTML)
  phone/                휴대폰 페이지 (HTML/JS)
```

빌드 결과물(`target/`)은 D 드라이브 프로젝트 폴더 안에 생깁니다 (수 GB가 될 수 있음).

## 9. 현재 구현 (첫 동작 버전)

```
[iPhone 브라우저]                              [Windows PC: RemoteDesk (Tauri, Rust)]
  phone/app.js                                   src-tauri/src/
   ├─ <canvas>에 그리기   ◀── WebSocket 바이너리 ──  capture.rs  DXGI 화면 캡처 (주 모니터)
   │   JPEG: createImageBitmap                     encode.rs   줄이기 + JPEG / H.264(openh264)
   │   H.264: VideoDecoder (https일 때만)          stream.rs   보내기·흐름 조절(휴대폰이 그린 뒤 ack)
   └─ 터치/키 → JSON ───── WebSocket 글자 ───────▶  input.rs    SendInput
       페이지·연결: http(s)://PC:8790  ───────────▶  web.rs      Tailscale 주소에만, Host·Origin 확인
                                                   access.rs   기기 확인·허락·QR (MakerHub 방식)
```

- 흐름 조절: 휴대폰이 그리지 못한 프레임이 2개 쌓이면 PC는 새 프레임을 만들지 않고 기다립니다 (회선이 느려도 밀리지 않음).
- 화면이 그대로면 보내지 않습니다 (사진 방식은 2초에 한 번 다시 보냄).
- https: 앱이 켜질 때 `tailscale cert`로 인증서를 받아 봅니다. 되면 `https://<PC이름>.<tailnet>.ts.net:8790/`, 안 되면 `http://100.x:8790/`.
  https를 쓰려면 Tailscale 관리 페이지 DNS에서 HTTPS를 켜야 하고, 그러면 PC 이름이 공개 인증서 기록에 남습니다
  ([Tailscale 문서](https://tailscale.com/docs/how-to/set-up-https-certificates)). 2026-11-29 기준 사용자 화면에서는 이 설정이 보이지 않았습니다.
- 기록 파일: `%APPDATA%\local.remotedesk.app\remotedesk.log`

### 잰 값 (2026-11-29, 이 PC, release 빌드, 1920x1080 → 1280x720, PC 자신에게 연결해서 잼)

| 방식 | 보낸 프레임 | 데이터 | 프레임당 (PC) |
|---|---|---|---|
| 사진 (JPEG, 품질 60) | 5초 평균 22.4fps (1초 단위 17~26) | 5초 평균 9.4Mbps | 변환 4.7ms + 압축 7.6~8.4ms |
| H.264 (openh264, 4Mbps 목표) | 화면이 바뀔 때만 (7~19fps) | 화면 변화 적을 때 0.3Mbps 이하 | 변환 8ms + 압축 20ms |

- iPhone에서 사진 방식으로 화면이 보이는 것은 사용자가 확인했습니다. iPhone에서의 프레임 수·지연, 터치 입력은 아직 재지/확인하지 않았습니다.
- 개발용(debug) 빌드는 변환이 70~100ms로 느립니다. 실제로 쓸 때는 release 빌드를 씁니다.

### 다음에 할 것

- iPhone에서 터치·키 입력 확인, 휴대폰 쪽 숫자(그린 fps, 왕복 시간) 기록
- https(H.264) 경로를 실제 iPhone에서 확인 (HTTPS 설정을 켤 수 있게 되면)
- 사진 방식 데이터 줄이기 (바뀐 부분만 보내기 등), 그래픽카드 압축, 여러 모니터, 설치 파일

## 10. 2026-11-29 사용자 요청으로 바꾼 것

- JPEG만 씁니다 (H.264·https 코드 제거).
- 휴대폰 배치: 위 PC 화면(보기 전용) / 아래 터치패드 + [왼쪽·가운데·오른쪽 클릭] + 버튼식 키보드.
  터치패드는 상대 이동(SendInput 상대 좌표), 버튼을 누른 채 패드를 움직이면 드래그.
  키보드는 누르는 즉시 가상 키를 보냅니다. 한글은 PC 입력기(한/영 키)로 들어갑니다.
- 화질은 숫자로 고릅니다: 화면 크기 1440p~144p(세로 화소 기준), JPEG 품질 30~90%, 초당 5~30장, 마우스 속도 1~10.
  연결 중 바꾸면 바로 적용됩니다 ({"t":"quality"} 메시지).
- 부분 확대: 화면 위 [−][배율][+] (1~6배). PC가 커서 위치({"t":"cur"})를 보내서, 확대 중 커서가 보이는 곳의 가장자리 25%로 가면 화면이 따라갑니다.
- 많이 줄일 때(2배 넘게)는 먼저 2x2 평균으로 절반씩 줄여서 글자가 덜 깨지게 했습니다.
- PC 안 시험(release): 720p 품질 60% 약 20장/초, 장마다 줄이기 4.7~4.9ms + JPEG 8.2~8.3ms. 연결 중 144p로 바꾸면 256x144로 바로 바뀜.
- 이어서: 마우스/키보드는 탭으로 하나만 보이고, 키보드는 남은 높이에 맞춰 키 높이가 줄어듭니다.
  설정(화면 크기·선명도·초당 장수·마우스 속도·패드 톡 클릭·커서 따라 이동)은 PC 화면을 톡 치면 나오는 ⚙ 설정 창에 있습니다.
  iPhone에서 사용자가 이 배치를 확인했습니다 (2026-11-29).

## 11. H.264로 바꿈 (2026-12-04)

사용자가 Tailscale HTTPS를 켜고 H.264를 요청했습니다. 9~10장의 "JPEG만"은 이제 예비 방식입니다.

- 압축: `h264.rs`. 그래픽카드 압축 장치를 Media Foundation으로 씁니다. openh264(CPU)는 글자가 많은 720p에서 장당 23~82ms라 쓰지 않습니다.
- https: `tls.rs`. 8790 포트 하나에서 http와 https를 같이 받습니다 (첫 글자로 구분). 인증서는 `tailscale cert`, 12시간마다 확인.
- http로 연 페이지는 https가 실제로 열리는지 확인한 뒤 옮겨 갑니다. 안 열리면 http에서 JPEG.
- JPEG로 돌아가는 경우: 설정에서 JPEG 선택, 브라우저에 VideoDecoder 없음, 풀기 2번 실패, PC 압축 장치 실패.

PC 안 시험 (release, RTX 2060 SUPER, 품질 60%, 실제 화면에서 마우스만 움직임, 약 5초):

| 방식 | 720p 장당 | 1080p 장당 |
|---|---|---|
| JPEG | 86KB (약 15Mbps) | 181KB (약 31Mbps) |
| H.264 | 1.9KB (1Mbps 이하) | 1.9KB (1.2Mbps 이하) |

글자가 가득한 화면을 스크롤할 때: 720p 장당 6KB·4ms, 1080p 11KB·7ms. 첫 장(키프레임)은 JPEG와 비슷한 크기입니다.
Edge에서 풀기·색·크기 변경·JPEG 전환을 확인했습니다.

첫 iPhone 시험 (iOS 16.7, 기록 파일 기준): 사용자 화면에 나오지 않았습니다.
- avcC 형식은 매번 "Decoder failure", Annex B 형식은 풀림 → Annex B를 먼저 씁니다.
- 풀린 영상을 `ctx.drawImage`로 그리면 까맣게 나옴 (사용자 확인). 풀린 화소 자체는 정상 → 화소를 꺼내(copyTo) 색을 직접 계산해 그립니다.
- 휴대폰의 문제는 PC 기록 파일(remotedesk.log)에 "휴대폰#번호"로 남습니다.
- 사용자가 iPhone에서 잘 나오는 것을 확인했습니다 (2026-12-04). 720p 한 장 그리기 36~56ms (기록 파일), 1080p는 재지 않았습니다.
- 이어서: 색 계산과 그리기를 휴대폰 그래픽 장치(WebGL, `#vg`)로 옮겼습니다. 안 되면 CPU로 그립니다. 첫 장의 밝기를 비교해 확인합니다. iPhone(iOS 16.7)에서 720p 한 장 36~56ms → 2~3ms (첫 장만 339ms), 사용자가 잘 나오는 것을 확인했습니다 (2026-12-04).
