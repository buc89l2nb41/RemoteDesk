# RemoteDesk

휴대폰 브라우저에서 내 Windows PC 화면을 보고 터치·키보드로 조작하는 프로그램입니다.
연결은 Tailscale(내 계정 기기끼리만), 화면·입력은 그 위의 WebSocket으로 보냅니다 (https면 H.264, 아니면 사진 JPEG). 인터넷 중계 서버는 쓰지 않습니다.

설계: [docs/DESIGN.md](docs/DESIGN.md)

## 쓰는 법

1. PC와 휴대폰에 [Tailscale](https://tailscale.com/download)을 설치하고 **같은 계정**으로 로그인합니다.
2. PC에서 RemoteDesk를 켭니다. 창에 "휴대폰 입구 열림"과 주소(`http://100.x.x.x:8790/`)가 보입니다.
3. 처음 한 번: 창에서 **[QR 만들기]** → 휴대폰 카메라로 찍기. 그 휴대폰이 자동으로 허락됩니다.
   (또는 창의 기기 목록에서 휴대폰을 체크한 뒤, 휴대폰 브라우저로 그 주소를 엽니다.)
4. 다음부터는 휴대폰 브라우저에서 그 주소만 열면 됩니다. 홈 화면에 추가해 두면 편합니다.

## 휴대폰 조작

| 동작 | PC에서 |
|---|---|
| 탭 | 왼쪽 클릭 (빠르게 두 번 = 더블클릭) |
| 길게 누르기 | 오른쪽 클릭 |
| 한 손가락 끌기 | 드래그 |
| 두 손가락 위아래 | 스크롤 |
| 두 손가락 벌리기/모으기 | 휴대폰 화면에서만 확대 (확대 중 두 손가락 이동 = 둘러보기, ⤢ = 원래대로) |
| ⌨ | 글자 상자 열기. 적고 [보내기] (한글 가능) |
| Ctrl/Alt/Shift | 눌러 두면 다음 키나 한 글자와 같이 눌림 |

## Windows 방화벽

처음 켤 때 Windows가 허용할지 물으면 **허용**을 눌러 주세요. 물어보지 않았는데 휴대폰에서 연결되지 않으면,
관리자 PowerShell에서 아래 명령을 실행하면 Tailscale 주소(100.64.0.0/10)에서 오는 연결만 허용합니다
(경로는 실제 실행 파일 위치로 바꿔 주세요).

```powershell
New-NetFirewallRule -DisplayName "RemoteDesk (Tailscale만)" -Direction Inbound -Action Allow -Program "D:\Claude\RemoteDesk\src-tauri\target\release\remotedesk.exe" -RemoteAddress 100.64.0.0/10
```

## 개발

```powershell
cd D:\Claude\RemoteDesk\src-tauri; cargo run --release
```

- 시험용 환경 변수: `REMOTEDESK_PORT` (기본 8790), `REMOTEDESK_ALLOW_SELF=1` (이 PC 자신의 Tailscale 주소로 들어오는 것도 허락. PC 브라우저로 시험할 때만)
- 허락한 기기 목록: `%APPDATA%\local.remotedesk.app\devices.json`

## 알려진 한계 (첫 버전)

- 주 모니터 하나만 보입니다. 소리는 없습니다.
- 잠금 화면, Ctrl+Alt+Del, UAC 확인 창은 조작할 수 없습니다. 관리자 권한 창을 조작하려면 RemoteDesk도 관리자로 실행해야 합니다.
- 한 번에 한 기기만 연결됩니다 (새로 연결하면 이전 연결은 끊깁니다).
- 압축은 CPU(openh264)로 합니다. 그래픽카드 압축은 다음 단계입니다.
