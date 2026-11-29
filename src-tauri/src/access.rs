// 기기 허락: MakerHub server/remote.mjs와 같은 방식입니다.
// - 웹서버는 PC의 Tailscale 주소에만 엽니다.
// - 요청이 온 Tailscale 주소로 어느 기기인지 알아봅니다 (`tailscale status --json`).
//   Tailscale 주소는 기기마다 암호 열쇠로 묶여 있어 다른 기기가 흉내 낼 수 없습니다.
// - 내 계정 기기 중 PC 창에서 체크한 기기만 들어옵니다. 5분짜리 일회용 QR을 연 기기는 자동으로 체크됩니다.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const PAIR_TTL: Duration = Duration::from_secs(5 * 60);
const PEER_TTL: Duration = Duration::from_secs(30);
const PEER_MISS: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Serialize)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub os: String,
    pub online: bool,
    pub mine: bool,
    pub ips: Vec<String>,
    #[serde(skip)]
    pub dns: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Allowed {
    pub id: String,
    pub name: String,
    pub os: String,
    pub added: u64,
    #[serde(default)]
    pub last_seen: u64,
    /// 휴대폰 화면 설정 (화질, 마우스 속도 등). 휴대폰 브라우저가 저장을 지워도 남도록 PC에 둡니다.
    #[serde(default)]
    pub prefs: serde_json::Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct TsStatus {
    pub installed: bool,
    pub running: bool,
    pub ip: Option<String>,
    pub name: String,
    pub dns: Option<String>,
    pub error: Option<String>,
}

pub struct Access {
    file: PathBuf,
    pub allowed: Vec<Allowed>,
    peers: Vec<Peer>,
    self_peer: Option<Peer>,
    peers_at: Option<Instant>,
    pair: Option<([u8; 32], Instant)>,
    fails: Vec<Instant>,
    /// 시험용: 이 PC 자신(Tailscale 주소)도 허락된 기기로 봅니다. REMOTEDESK_ALLOW_SELF=1
    allow_self: bool,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn find_tailscale() -> Option<PathBuf> {
    let p = PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe");
    if p.exists() {
        return Some(p);
    }
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path).map(|d| d.join("tailscale.exe")).find(|p| p.exists())
    })
}

/// (내 PC 정보, 기기 목록)
pub fn tailscale_status() -> Result<(Peer, Vec<Peer>), String> {
    let exe = find_tailscale().ok_or("Tailscale이 설치되어 있지 않습니다.")?;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new(exe)
        .args(["status", "--json"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Tailscale 실행 실패: {e}"))?;
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|_| "Tailscale 상태를 읽지 못했습니다.".to_string())?;
    if v["BackendState"].as_str() != Some("Running") {
        return Err("Tailscale이 꺼져 있거나 로그인되지 않았습니다.".into());
    }
    let me = v["Self"]["UserID"].clone();
    let conv = |p: &serde_json::Value| Peer {
        id: p["ID"].as_str().unwrap_or("").to_string(),
        name: p["HostName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| p["DNSName"].as_str().unwrap_or("").split('.').next().unwrap_or("").to_string()),
        os: p["OS"].as_str().unwrap_or("").to_string(),
        online: p["Online"].as_bool().unwrap_or(false),
        mine: p["UserID"] == me,
        dns: p["DNSName"].as_str().unwrap_or("").trim_end_matches('.').to_string(),
        ips: p["TailscaleIPs"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default(),
    };
    let self_peer = conv(&v["Self"]);
    let peers = v["Peer"]
        .as_object()
        .map(|o| o.values().map(conv).filter(|p| !p.id.is_empty()).collect())
        .unwrap_or_default();
    Ok((self_peer, peers))
}

impl Access {
    pub fn new(file: PathBuf) -> Self {
        let allowed = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| serde_json::from_value(v["allowed"].clone()).ok())
            .unwrap_or_default();
        Self {
            file,
            allowed,
            peers: vec![],
            self_peer: None,
            peers_at: None,
            pair: None,
            fails: vec![],
            allow_self: std::env::var("REMOTEDESK_ALLOW_SELF").as_deref() == Ok("1"),
        }
    }

    fn save(&self) {
        if let Some(dir) = self.file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(
            &self.file,
            serde_json::to_string_pretty(&serde_json::json!({ "allowed": self.allowed })).unwrap_or_default(),
        );
    }

    pub fn status(&mut self) -> TsStatus {
        let installed = find_tailscale().is_some();
        match self.refresh(true) {
            Ok(()) => {
                let s = self.self_peer.clone().unwrap();
                TsStatus {
                    installed,
                    running: true,
                    ip: s.ips.iter().find(|i| !i.contains(':')).cloned(),
                    dns: Some(s.dns.clone()).filter(|d| !d.is_empty()),
                    name: s.name,
                    error: None,
                }
            }
            Err(e) => TsStatus { installed, running: false, ip: None, name: String::new(), dns: None, error: Some(e) },
        }
    }

    pub fn refresh(&mut self, force: bool) -> Result<(), String> {
        if let Some(at) = self.peers_at {
            let age = at.elapsed();
            if age < PEER_MISS || (!force && age < PEER_TTL) {
                return Ok(());
            }
        }
        let (me, peers) = tailscale_status()?;
        self.self_peer = Some(me);
        self.peers = peers;
        self.peers_at = Some(Instant::now());
        Ok(())
    }

    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    /// 요청이 온 주소 → 내 계정 기기. 모르는 주소면 목록을 한 번 다시 읽어 봅니다.
    pub fn peer_for(&mut self, ip: &str) -> Option<Peer> {
        let _ = self.refresh(false);
        let find = |a: &Access| {
            if a.allow_self {
                if let Some(s) = &a.self_peer {
                    if s.ips.iter().any(|i| i == ip) {
                        return Some(s.clone());
                    }
                }
            }
            a.peers.iter().find(|p| p.ips.iter().any(|i| i == ip)).cloned()
        };
        let p = find(self).or_else(|| {
            let _ = self.refresh(true);
            find(self)
        })?;
        p.mine.then_some(p)
    }

    pub fn is_allowed(&mut self, peer: &Peer) -> bool {
        if self.allow_self && self.self_peer.as_ref().map(|s| &s.id) == Some(&peer.id) {
            return true;
        }
        if let Some(a) = self.allowed.iter_mut().find(|a| a.id == peer.id) {
            a.last_seen = now_secs();
            true
        } else {
            false
        }
    }

    pub fn prefs(&self, id: &str) -> serde_json::Value {
        self.allowed.iter().find(|a| a.id == id).map(|a| a.prefs.clone()).unwrap_or_default()
    }

    /// 허락된 기기의 설정만 저장합니다 (작은 글자 값만, 4KB까지).
    pub fn set_prefs(&mut self, id: &str, v: serde_json::Value) -> bool {
        let ok = v.is_object() && v.to_string().len() <= 4096;
        match self.allowed.iter_mut().find(|a| a.id == id) {
            Some(a) if ok => {
                a.prefs = v;
                self.save();
                true
            }
            _ => false,
        }
    }

    pub fn set_allowed(&mut self, id: &str, on: bool) {
        if on {
            if self.allowed.iter().any(|a| a.id == id) {
                return;
            }
            let p = self.peers.iter().find(|p| p.id == id && p.mine).cloned();
            if let Some(p) = p {
                self.allowed.push(Allowed { id: p.id, name: p.name, os: p.os, added: now_secs(), last_seen: 0, prefs: Default::default() });
            }
        } else {
            self.allowed.retain(|a| a.id != id);
        }
        self.save();
    }

    /// 새 일회용 QR 번호를 만듭니다 (5분).
    pub fn new_pair_code(&mut self) -> String {
        let bytes: [u8; 16] = rand::random();
        let code: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        self.pair = Some((Sha256::digest(code.as_bytes()).into(), Instant::now() + PAIR_TTL));
        code
    }

    pub fn pair_expires_in(&self) -> Option<u64> {
        self.pair.and_then(|(_, t)| t.checked_duration_since(Instant::now())).map(|d| d.as_secs())
    }

    pub fn cancel_pair(&mut self) {
        self.pair = None;
    }

    /// QR 번호가 맞으면 그 기기를 허락 목록에 넣고 번호는 버립니다.
    pub fn try_pair(&mut self, peer: &Peer, code: &str) -> Result<(), &'static str> {
        self.fails.retain(|t| t.elapsed() < Duration::from_secs(60));
        if self.fails.len() >= 10 {
            return Err("잘못된 시도가 많아 잠시 막았습니다. 1분 뒤 다시 해 주세요.");
        }
        let Some((hash, exp)) = self.pair else { return Err("QR이 없거나 이미 쓰였습니다. PC 창에서 새 QR을 만들어 주세요.") };
        if Instant::now() > exp {
            self.pair = None;
            return Err("QR 시간(5분)이 지났습니다. PC 창에서 새 QR을 만들어 주세요.");
        }
        let got: [u8; 32] = Sha256::digest(code.as_bytes()).into();
        // 길이가 같은 해시끼리 비교하므로 시간 차로 번호가 새지 않습니다.
        let same = got.iter().zip(hash.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0;
        if !same {
            self.fails.push(Instant::now());
            return Err("QR 번호가 맞지 않습니다.");
        }
        self.pair = None;
        if !self.allowed.iter().any(|a| a.id == peer.id) {
            self.allowed.push(Allowed {
                id: peer.id.clone(),
                name: peer.name.clone(),
                os: peer.os.clone(),
                added: now_secs(),
                last_seen: now_secs(),
                prefs: Default::default(),
            });
            self.save();
        }
        Ok(())
    }
}
