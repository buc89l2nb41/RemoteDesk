// 화면 캡처: DXGI Desktop Duplication으로 주 모니터를 읽습니다.
// 화면이 바뀔 때만 새 프레임이 옵니다. 마우스 커서는 따로 그려 넣어야 해서 위치만 기억합니다.
use anyhow::{anyhow, Result};
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::*;

pub struct Capturer {
    /// 지난번 next()에서 새 화면을 기다린 시간 (복사 시간은 빼고)
    pub waited: std::time::Duration,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    pub width: usize,
    pub height: usize,
    /// BGRA, 줄 사이 빈칸 없이 width*4 바이트씩
    pub buf: Vec<u8>,
    pub cursor: Option<(i32, i32)>,
}

pub enum Next {
    Frame,
    Same,
}

impl Capturer {
    pub fn new() -> Result<Self> {
        unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.ok_or_else(|| anyhow!("D3D11 장치 없음"))?;
            let context = context.ok_or_else(|| anyhow!("D3D11 context 없음"))?;
            let dxgi: IDXGIDevice = device.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let output = adapter.EnumOutputs(0)?; // 주 모니터
            let output1: IDXGIOutput1 = output.cast()?;
            let dup = output1.DuplicateOutput(&device)?;
            let desc = dup.GetDesc();
            let width = desc.ModeDesc.Width as usize;
            let height = desc.ModeDesc.Height as usize;
            // 마우스가 움직이기 전에도 커서 위치를 알 수 있게 (주 모니터는 왼쪽 위가 0,0)
            let mut pt = windows::Win32::Foundation::POINT::default();
            let cursor = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt)
                .ok()
                .filter(|_| pt.x >= 0 && pt.y >= 0 && (pt.x as usize) < width && (pt.y as usize) < height)
                .map(|_| (pt.x, pt.y));
            Ok(Self {
                device,
                context,
                dup,
                staging: None, waited: Default::default(),
                width,
                height,
                buf: vec![0; width * height * 4],
                cursor,
            })
        }
    }

    /// 새 화면을 기다립니다. 화면이 그대로면 Same.
    pub fn next(&mut self, timeout_ms: u32) -> Result<Next> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            let t = std::time::Instant::now();
            let got = self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res);
            self.waited = t.elapsed();
            match got {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Next::Same),
                Err(e) => return Err(e.into()),
            }
            let result = self.read_frame(&info, res);
            let _ = self.dup.ReleaseFrame();
            result
        }
    }

    unsafe fn read_frame(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, res: Option<IDXGIResource>) -> Result<Next> {
        if info.LastMouseUpdateTime != 0 {
            let p = info.PointerPosition;
            self.cursor = if p.Visible.as_bool() { Some((p.Position.x, p.Position.y)) } else { None };
        }
        if info.LastPresentTime == 0 {
            // 커서만 움직였습니다. 아직 화면을 한 번도 못 받았으면 (까만 화면이라) 보내지 않습니다.
            return Ok(if info.LastMouseUpdateTime != 0 && self.staging.is_some() { Next::Frame } else { Next::Same });
        }
        let res = res.ok_or_else(|| anyhow!("프레임 없음"))?;
        let tex: ID3D11Texture2D = res.cast()?;
        if self.staging.is_none() {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                return Err(anyhow!("지원하지 않는 화면 형식: {:?}", desc.Format));
            }
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut st = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut st))?;
            self.staging = st;
        }
        let staging = self.staging.as_ref().unwrap();
        self.context.CopyResource(staging, &tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch as usize;
        let row = self.width * 4;
        let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * self.height);
        for y in 0..self.height {
            self.buf[y * row..(y + 1) * row].copy_from_slice(&src[y * pitch..y * pitch + row]);
        }
        self.context.Unmap(staging, 0);
        Ok(Next::Frame)
    }
}
