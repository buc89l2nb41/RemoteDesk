// 한 포트에서 http와 https를 같이 받습니다 (연결의 첫 글자를 보고 구분).
// https는 휴대폰 브라우저가 H.264를 풀게 해 주는 데 필요합니다. 인증서는 Tailscale이 발급합니다.
// 인증서를 못 받아도 http(JPEG)는 그대로 됩니다.
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

/// https 준비 상태. 인증서를 받으면 채워집니다.
pub type Shared = Arc<RwLock<Option<TlsAcceptor>>>;

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
type Io = Box<dyn Stream>;

pub struct Dual {
    rx: mpsc::Receiver<(Io, SocketAddr)>,
    addr: SocketAddr,
    tasks: Vec<JoinHandle<()>>,
}

impl Dual {
    /// cert: (Tailscale 이름, 인증서를 둘 폴더)
    pub async fn bind(addr: SocketAddr, tls: Shared, cert: Option<(String, PathBuf)>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let (tx, rx) = mpsc::channel(16);
        let shared = tls.clone();
        let mut tasks = vec![tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((s, from)) => {
                        let (tx, tls) = (tx.clone(), shared.clone());
                        tokio::spawn(async move {
                            if let Ok(Some(io)) = tokio::time::timeout(Duration::from_secs(10), open(s, tls)).await {
                                let _ = tx.send((io, from)).await;
                            }
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        })];
        if let Some((dns, dir)) = cert {
            // 인증서는 90일짜리라 켜져 있는 동안 12시간마다 다시 확인합니다 (갱신은 Tailscale이 함).
            tasks.push(tokio::spawn(async move {
                loop {
                    let (d, p) = (dns.clone(), dir.clone());
                    let r = tokio::task::spawn_blocking(move || load(&d, &p)).await.unwrap_or_else(|e| Err(e.to_string()));
                    let wait = match r {
                        Ok(a) => {
                            crate::log(&format!("https 준비됨: {dns}"));
                            *tls.write().unwrap() = Some(a);
                            12 * 3600
                        }
                        Err(e) => {
                            crate::log(&format!("https 안 됨 (JPEG로 동작): {e}"));
                            600
                        }
                    };
                    tokio::time::sleep(Duration::from_secs(wait)).await;
                }
            }));
        }
        Ok(Self { rx, addr, tasks })
    }
}

async fn open(s: TcpStream, tls: Shared) -> Option<Io> {
    let _ = s.set_nodelay(true); // 작은 입력·화면도 모으지 않고 바로
    let mut first = [0u8; 1];
    if s.peek(&mut first).await.ok()? == 0 {
        return None;
    }
    if first[0] != 0x16 {
        return Some(Box::new(s)); // http
    }
    let acceptor = tls.read().unwrap().clone()?;
    Some(Box::new(acceptor.accept(s).await.ok()?))
}

impl Drop for Dual {
    fn drop(&mut self) {
        self.tasks.iter().for_each(|t| t.abort());
    }
}

impl axum::serve::Listener for Dual {
    type Io = Io;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Io, SocketAddr) {
        match self.rx.recv().await {
            Some(c) => c,
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.addr)
    }
}

/// Tailscale에서 인증서를 받아 (또는 갱신해) 읽습니다.
fn load(dns: &str, dir: &Path) -> Result<TlsAcceptor, String> {
    use std::os::windows::process::CommandExt;
    use tokio_rustls::rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    let exe = crate::access::find_tailscale().ok_or("Tailscale 없음")?;
    let (cert, key) = (dir.join("tls.crt"), dir.join("tls.key"));
    let out = std::process::Command::new(exe)
        .arg("cert")
        .arg("--cert-file")
        .arg(&cert)
        .arg("--key-file")
        .arg(&key)
        .arg(dns)
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(&cert)
        .and_then(|i| i.collect())
        .map_err(|e| format!("인증서 읽기 실패: {e}"))?;
    let key = PrivateKeyDer::from_pem_file(&key).map_err(|e| format!("키 읽기 실패: {e}"))?;
    #[allow(deprecated)] // 바깥을 이미 Tailscale이 암호화합니다
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let mut c = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| format!("인증서 설정 실패: {e}"))?;
    c.alpn_protocols = vec![b"http/1.1".to_vec()]; // WebSocket이 확실히 되도록
    Ok(TlsAcceptor::from(Arc::new(c)))
}
