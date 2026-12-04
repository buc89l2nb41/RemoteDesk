// H.264 압축: 그래픽카드의 압축 장치를 Windows Media Foundation으로 씁니다.
// (CPU 압축은 이 PC에서 720p 한 장에 20~80ms가 걸려 쓰지 않습니다.)
// 장치가 없거나 실패하면 부르는 쪽이 JPEG로 돌아갑니다.
use anyhow::{anyhow, bail, Result};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

/// 한 장을 넣고 결과를 기다리는 최대 시간
const WAIT: Duration = Duration::from_millis(500);

pub struct H264 {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    w: usize,
    h: usize,
    nv12: Vec<u8>,
    need_input: u32,
    have_output: u32,
    n: i64,
    /// (가로, 세로, 선명도): 바뀌면 압축기를 새로 만듭니다
    pub key: (usize, usize, u32),
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn media_type(sub: &windows::core::GUID, w: usize, h: usize) -> windows::core::Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w as u32, h as u32))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(30, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

impl H264 {
    /// quality: 휴대폰의 선명도 % (20~95). 높을수록 덜 뭉갭니다.
    pub fn new(w: usize, h: usize, quality: u32) -> Result<Self> {
        // 선명도 90% → QP 18, 60% → 26, 30% → 34
        let qp = (42.0 - quality as f32 * 0.267).round().clamp(12.0, 40.0) as u64;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let want = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let (mut list, mut count) = (std::ptr::null_mut(), 0u32);
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                None,
                Some(&want),
                &mut list,
                &mut count,
            )?;
            let found: Vec<IMFActivate> =
                (0..count as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as *const _));
            let mut last = anyhow!("그래픽카드에 H.264 압축 장치가 없습니다");
            for a in found {
                match Self::open(&a, w, h, quality, qp) {
                    Ok(e) => return Ok(e),
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
    }

    unsafe fn open(a: &IMFActivate, w: usize, h: usize, quality: u32, qp: u64) -> Result<Self> {
        let mft: IMFTransform = a.ActivateObject()?;
        let attrs = mft.GetAttributes()?;
        attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        // 장치마다 지원하는 설정이 달라서, 안 되는 설정은 넘어갑니다.
        if let Ok(api) = mft.cast::<ICodecAPI>() {
            let set = |id: &windows::core::GUID, v: VARIANT| {
                let _ = api.SetValue(id, &v);
            };
            set(&CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_Quality.0 as u32));
            set(&CODECAPI_AVEncVideoEncodeQP, VARIANT::from(qp));
            set(&CODECAPI_AVLowLatencyMode, VARIANT::from(true));
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32));
            set(&CODECAPI_AVEncMPVGOPSize, VARIANT::from(100_000u32)); // 키프레임은 처음 한 번만
        }
        let out = media_type(&MFVideoFormat_H264, w, h)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 12_000_000)?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
        mft.SetOutputType(0, &out, 0)?;
        mft.SetInputType(0, &media_type(&MFVideoFormat_NV12, w, h)?, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        let events = mft.cast()?;
        Ok(Self { mft, events, w, h, nv12: vec![0; w * h * 3 / 2], need_input: 0, have_output: 0, n: 0, key: (w, h, quality) })
    }

    #[allow(non_upper_case_globals)] // Windows 상수 이름
    /// 장치가 보낸 알림을 받아 둡니다. 시간 안에 원하는 것이 오면 true
    fn wait(&mut self, want: fn(&Self) -> bool) -> Result<bool> {
        let t = Instant::now();
        while !want(self) {
            match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => match MF_EVENT_TYPE(unsafe { e.GetType()? } as i32) {
                    METransformNeedInput => self.need_input += 1,
                    METransformHaveOutput => self.have_output += 1,
                    MEError => bail!("압축 장치 오류: {:?}", unsafe { e.GetStatus()? }),
                    _ => {}
                },
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if t.elapsed() > WAIT {
                        return Ok(false);
                    }
                    std::thread::sleep(Duration::from_micros(300));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(true)
    }

    /// BGRA 한 장을 압축합니다. 첫 장은 키프레임입니다.
    pub fn encode(&mut self, bgra: &[u8]) -> Result<Vec<u8>> {
        to_nv12(bgra, self.w, self.h, &mut self.nv12);
        if !self.wait(|s| s.need_input > 0)? {
            bail!("압축 장치가 응답하지 않습니다");
        }
        unsafe {
            let buf = MFCreateMemoryBuffer(self.nv12.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(self.nv12.as_ptr(), p, self.nv12.len());
            buf.Unlock()?;
            buf.SetCurrentLength(self.nv12.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(self.n * 333_333)?;
            s.SetSampleDuration(333_333)?;
            self.n += 1;
            self.need_input -= 1;
            self.mft.ProcessInput(0, &s, 0)?;
        }
        if !self.wait(|s| s.have_output > 0)? {
            bail!("압축 결과가 나오지 않습니다");
        }
        let mut data = Vec::new();
        while self.have_output > 0 {
            self.have_output -= 1;
            self.take(&mut data)?;
        }
        Ok(data)
    }

    fn take(&mut self, data: &mut Vec<u8>) -> Result<()> {
        unsafe {
            let info = self.mft.GetOutputStreamInfo(0)?;
            let own = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0;
            let sample = if own {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max((self.w * self.h * 2) as u32))?)?;
                Some(s)
            } else {
                None
            };
            let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(sample), ..Default::default() }];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut o, &mut status);
            let sample = ManuallyDrop::take(&mut o[0].pSample);
            drop(ManuallyDrop::take(&mut o[0].pEvents));
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(0, 0)?;
                    self.mft.SetOutputType(0, &t, 0)?;
                    if !self.wait(|s| s.have_output > 0)? {
                        bail!("압축 결과가 나오지 않습니다");
                    }
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            }
            let buf = sample.ok_or(anyhow!("빈 결과"))?.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut p, None, Some(&mut len))?;
            data.extend_from_slice(std::slice::from_raw_parts(p, len as usize));
            buf.Unlock()?;
        }
        Ok(())
    }
}

impl Drop for H264 {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

/// BGRA → NV12 (BT.709 제한 범위)
fn to_nv12(bgra: &[u8], w: usize, h: usize, out: &mut [u8]) {
    let (yp, uv) = out.split_at_mut(w * h);
    for (o, p) in yp.iter_mut().zip(bgra.chunks_exact(4)) {
        let (b, g, r) = (p[0] as i32, p[1] as i32, p[2] as i32);
        *o = (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16) as u8;
    }
    // 색은 2x2 칸의 평균
    for (two, row) in bgra.chunks_exact(w * 8).zip(uv.chunks_exact_mut(w)) {
        let (r0, r1) = two.split_at(w * 4);
        for ((a, b), o) in r0.chunks_exact(8).zip(r1.chunks_exact(8)).zip(row.chunks_exact_mut(2)) {
            let s = |c: usize| (a[c] as i32 + a[c + 4] as i32 + b[c] as i32 + b[c + 4] as i32 + 2) >> 2;
            let (b, g, r) = (s(0), s(1), s(2));
            o[0] = (((-26 * r - 86 * g + 112 * b + 128) >> 8) + 128) as u8;
            o[1] = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{jpeg, out_size, scale_bgra};

    /// 속도·크기 재기: BENCH_BGRA=1920x1080 BGRA 파일, cargo test --release bench -- --ignored --nocapture
    #[test]
    #[ignore]
    fn bench() {
        let buf = std::fs::read(std::env::var("BENCH_BGRA").unwrap()).unwrap();
        for max_h in [144, 360, 720, 1080] {
            let (w, h) = out_size(1920, 1080, max_h);
            let mut base = Vec::new();
            scale_bgra(&buf, 1920, 1080, &mut base, w, h);
            let t = Instant::now();
            let mut enc = H264::new(w, h, 60).unwrap();
            let open = t.elapsed();
            let t = Instant::now();
            let first = enc.encode(&base).unwrap();
            println!("{w}x{h}: 준비 {open:?}, 첫 장 {}B {:?}, JPEG {}B", first.len(), t.elapsed(), jpeg(&base, w, h, 60).unwrap().len());
            println!("  앞부분 {:02x?}", &first[..48]);
            let mut all = first;
            for (name, step) in [("그대로", 0usize), ("스크롤", h / 45)] {
                let (mut bytes, mut sum, mut worst) = (0, 0.0, 0.0f64);
                for i in 1..=40 {
                    let mut f = base.clone();
                    f.rotate_left((i * step % h) * w * 4);
                    let t1 = Instant::now();
                    let d = enc.encode(&f).unwrap();
                    let ms = t1.elapsed().as_secs_f64() * 1000.0;
                    bytes += d.len();
                    sum += ms;
                    worst = worst.max(ms);
                    all.extend(d);
                }
                println!("  {name}: 평균 {:.1}ms 최대 {worst:.1}ms, 장당 {}B", sum / 40.0, bytes / 40);
            }
            if let Ok(d) = std::env::var("BENCH_OUT") {
                std::fs::write(format!("{d}/{h}.h264"), all).unwrap();
            }
        }
    }
}
