// 휴대폰에서 온 입력을 Windows SendInput으로 넣습니다.
// 터치패드: rel(상대 이동, 픽셀), down/up(현재 위치에서 버튼). move 좌표는 0~1 비율 (주 모니터 기준).
use serde::Deserialize;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Deserialize, Debug)]
#[serde(tag = "t", rename_all = "lowercase")]
// keydown / keyup 은 소문자 이름
pub enum Msg {
    Move { x: f64, y: f64 },
    Rel { dx: i32, dy: i32 },
    Down { b: u8 },
    Up { b: u8 },
    Wheel { dy: i32, #[serde(default)] dx: i32 },
    Text { s: String },
    /// 특수키. mods: "ctrl", "alt", "shift", "win"
    Key { k: String, #[serde(default)] mods: Vec<String> },
    /// 키를 누른 채로 두기 / 떼기 (Win 키처럼 실제 키보드와 같게)
    KeyDown { k: String },
    KeyUp { k: String },
    Ping { n: f64 },
    /// 화질 바꾸기: 세로 크기(720p → 720), JPEG 품질(20~95), 초당 장수
    Quality { max_h: u32, q: u32, fps: u32 },
    /// 휴대폰이 프레임 하나를 다 그렸다는 알림 (흐름 조절)
    Ack,
    /// 휴대폰에서 생긴 문제를 PC 기록 파일에 남깁니다
    Log { s: String },
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, x: f64, y: f64, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: (x.clamp(0.0, 1.0) * 65535.0).round() as i32,
                dy: (y.clamp(0.0, 1.0) * 65535.0).round() as i32,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn vk_of(name: &str) -> Option<(VIRTUAL_KEY, bool)> {
    // (키, 확장키 여부)
    Some(match name {
        "Enter" => (VK_RETURN, false),
        "Backspace" => (VK_BACK, false),
        "Tab" => (VK_TAB, false),
        "Escape" => (VK_ESCAPE, false),
        "Delete" => (VK_DELETE, true),
        "Home" => (VK_HOME, true),
        "End" => (VK_END, true),
        "PageUp" => (VK_PRIOR, true),
        "PageDown" => (VK_NEXT, true),
        "ArrowLeft" => (VK_LEFT, true),
        "ArrowRight" => (VK_RIGHT, true),
        "ArrowUp" => (VK_UP, true),
        "ArrowDown" => (VK_DOWN, true),
        "Space" => (VK_SPACE, false),
        "Win" => (VK_LWIN, true),
        "Insert" => (VK_INSERT, true),
        "PrintScreen" => (VK_SNAPSHOT, true),
        "ContextMenu" => (VK_APPS, true),
        "-" => (VK_OEM_MINUS, false),
        "=" => (VK_OEM_PLUS, false),
        "[" => (VK_OEM_4, false),
        "]" => (VK_OEM_6, false),
        "\\" => (VK_OEM_5, false),
        ";" => (VK_OEM_1, false),
        "'" => (VK_OEM_7, false),
        "," => (VK_OEM_COMMA, false),
        "." => (VK_OEM_PERIOD, false),
        "/" => (VK_OEM_2, false),
        "`" => (VK_OEM_3, false),
        "HanEng" => (VK_HANGUL, false),
        "Hanja" => (VK_HANJA, false),
        s if s.len() == 2 && s.starts_with('F') || s.len() == 3 && s.starts_with('F') => {
            let n: u16 = s[1..].parse().ok()?;
            if !(1..=12).contains(&n) {
                return None;
            }
            (VIRTUAL_KEY(VK_F1.0 + n - 1), false)
        }
        s if s.len() == 1 => {
            let c = s.chars().next()?.to_ascii_uppercase();
            if c.is_ascii_alphanumeric() {
                (VIRTUAL_KEY(c as u16), false)
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

/// 앞에 있는 창이 쓰는 키보드 배치
fn foreground_layout() -> HKL {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) }
}

/// 글자 하나를 키보드의 어느 키(+Shift)로 치는지. ASCII 기호·숫자만 (영문자는 한글 상태면
/// 한글이 되므로 빼고), Shift만 같이 누르면 되는 것만 돌려줍니다.
fn layout_key(unit: u16, hkl: HKL) -> Option<(VIRTUAL_KEY, bool)> {
    if !(0x21..=0x7e).contains(&unit) {
        return None;
    }
    let r = unsafe { VkKeyScanExW(unit, hkl) };
    if r == -1 {
        return None;
    }
    let vk = (r as u16) & 0xff;
    let state = ((r as u16) >> 8) & 0xff;
    if state & !1 != 0 || vk == 0 || (0x41..=0x5a).contains(&vk) {
        return None;
    }
    Some((VIRTUAL_KEY(vk), state & 1 != 0))
}

/// 지금 PC에서 앞에 있는 창의 한글 입력 상태. true = 한글, false = 영어, None = 알 수 없음
pub fn ime_korean() -> Option<bool> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::Ime::{ImmGetDefaultIMEWnd, IME_CMODE_NATIVE};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_IME_CONTROL};
    const IMC_GETCONVERSIONMODE: usize = 1;
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let ime = ImmGetDefaultIMEWnd(hwnd);
        if ime.is_invalid() {
            return None;
        }
        let mut res: usize = 0;
        let r = SendMessageTimeoutW(
            ime,
            WM_IME_CONTROL,
            WPARAM(IMC_GETCONVERSIONMODE),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut res),
        );
        if r.0 == 0 {
            return None;
        }
        Some(res as u32 & IME_CMODE_NATIVE.0 != 0)
    }
}

/// 누른 채로 둔 키. 연결이 끊기면 모두 뗍니다 (PC에 Win이 눌린 채 남지 않게).
static HELD: std::sync::Mutex<Vec<(VIRTUAL_KEY, bool)>> = std::sync::Mutex::new(Vec::new());

pub fn release_all() {
    let held: Vec<_> = std::mem::take(&mut *HELD.lock().unwrap());
    for (vk, ext) in held {
        let ef = if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
        send(&[key(vk, 0, ef | KEYEVENTF_KEYUP)]);
    }
}

pub fn handle(m: Msg) {
    match m {
        Msg::Move { x, y } => send(&[mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, x, y, 0)]),
        Msg::Rel { dx, dy } => {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: dx.clamp(-2000, 2000),
                        dy: dy.clamp(-2000, 2000),
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            send(&[input]);
        }
        Msg::Down { b } | Msg::Up { b } => {
            let down = matches!(m, Msg::Down { .. });
            let f = match (b, down) {
                (0, true) => MOUSEEVENTF_LEFTDOWN,
                (0, false) => MOUSEEVENTF_LEFTUP,
                (1, true) => MOUSEEVENTF_MIDDLEDOWN,
                (1, false) => MOUSEEVENTF_MIDDLEUP,
                (2, true) => MOUSEEVENTF_RIGHTDOWN,
                (_, _) => MOUSEEVENTF_RIGHTUP,
            };
            send(&[mouse(f, 0.0, 0.0, 0)]);
        }
        Msg::Wheel { dy, dx } => {
            if dy != 0 {
                send(&[mouse(MOUSEEVENTF_WHEEL, 0.0, 0.0, dy.clamp(-1200, 1200))]);
            }
            if dx != 0 {
                send(&[mouse(MOUSEEVENTF_HWHEEL, 0.0, 0.0, dx.clamp(-1200, 1200))]);
            }
        }
        Msg::Text { s } => {
            let hkl = foreground_layout();
            let mut committed = false;
            let mut v = Vec::new();
            for unit in s.chars().take(2000).collect::<String>().encode_utf16() {
                if unit == '\n' as u16 {
                    v.push(key(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)));
                    v.push(key(VK_RETURN, 0, KEYEVENTF_KEYUP));
                    continue;
                }
                // 키보드에 있는 기호·숫자는 진짜 키로 누릅니다 ('.' = 마침표 키, '?' = Shift+/).
                // 글자 그대로 넣으면 한글 조합이 끝나지 않아, Chrome 같은 프로그램에서
                // 다음 한글이 기호 앞에 써집니다. 진짜 키는 실제 키보드처럼 조합을 먼저 끝냅니다.
                if let Some((vk, shift)) = layout_key(unit, hkl) {
                    if shift {
                        v.push(key(VK_SHIFT, 0, KEYBD_EVENT_FLAGS(0)));
                    }
                    v.push(key(vk, 0, KEYBD_EVENT_FLAGS(0)));
                    v.push(key(vk, 0, KEYEVENTF_KEYUP));
                    if shift {
                        v.push(key(VK_SHIFT, 0, KEYEVENTF_KEYUP));
                    }
                    continue;
                }
                // 키보드에 없는 기호(₩ € 등)는 글자 그대로 넣습니다. 한글 상태면 그 전에
                // 한/영 키를 두 번 눌러 조합 중인 한글을 끝냅니다 (한글 상태는 그대로).
                if !committed && ime_korean() == Some(true) {
                    for _ in 0..2 {
                        v.push(key(VK_HANGUL, 0, KEYBD_EVENT_FLAGS(0)));
                        v.push(key(VK_HANGUL, 0, KEYEVENTF_KEYUP));
                    }
                }
                committed = true;
                v.push(key(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
                v.push(key(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
            send(&v);
        }
        Msg::Key { k, mods } => {
            let Some((vk, ext)) = vk_of(&k) else { return };
            let mod_vks: Vec<VIRTUAL_KEY> = mods
                .iter()
                .filter_map(|m| match m.as_str() {
                    "ctrl" => Some(VK_CONTROL),
                    "alt" => Some(VK_MENU),
                    "shift" => Some(VK_SHIFT),
                    "win" => Some(VK_LWIN),
                    _ => None,
                })
                .collect();
            let ef = if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
            let mut v = Vec::new();
            for &m in &mod_vks {
                v.push(key(m, 0, KEYBD_EVENT_FLAGS(0)));
            }
            v.push(key(vk, 0, ef));
            v.push(key(vk, 0, ef | KEYEVENTF_KEYUP));
            for &m in mod_vks.iter().rev() {
                v.push(key(m, 0, KEYEVENTF_KEYUP));
            }
            send(&v);
        }
        Msg::KeyDown { k } => {
            let Some((vk, ext)) = vk_of(&k) else { return };
            let mut held = HELD.lock().unwrap();
            if !held.iter().any(|(v, _)| *v == vk) {
                held.push((vk, ext));
                let ef = if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
                send(&[key(vk, 0, ef)]);
            }
        }
        Msg::KeyUp { k } => {
            let Some((vk, ext)) = vk_of(&k) else { return };
            HELD.lock().unwrap().retain(|(v, _)| *v != vk);
            let ef = if ext { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
            send(&[key(vk, 0, ef | KEYEVENTF_KEYUP)]);
        }
        Msg::Ping { .. } | Msg::Quality { .. } | Msg::Ack | Msg::Log { .. } => {}
    }
}
