// 화면(BGRA) → 크기 줄이기 + YUV(I420) 바꾸기 → H.264 압축 (openh264, CPU)
use anyhow::Result;
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, RateControlMode, UsageType,
};
use openh264::formats::YUVSource;
use openh264::OpenH264API;

const ARROW: [&str; 12] = [
    "X", "XX", "X.X", "X..X", "X...X", "X....X", "X.....X", "X..XXXX", "X.X.X", "XX X.X", "X   X.X", "     XX",
];

pub struct I420 {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl YUVSource for I420 {
    fn dimensions(&self) -> (usize, usize) {
        (self.w, self.h)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (self.w, self.w / 2, self.w / 2)
    }
    fn y(&self) -> &[u8] {
        &self.data[..self.w * self.h]
    }
    fn u(&self) -> &[u8] {
        let n = self.w * self.h;
        &self.data[n..n + n / 4]
    }
    fn v(&self) -> &[u8] {
        let n = self.w * self.h;
        &self.data[n + n / 4..]
    }
}

/// 보낼 크기 (짝수). 원래보다 크게 하지는 않습니다.
pub fn out_size(sw: usize, sh: usize, max_w: usize) -> (usize, usize) {
    let (w, h) = if sw > max_w { (max_w, sh * max_w / sw) } else { (sw, sh) };
    (w & !1, h & !1)
}

impl I420 {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, data: vec![0; w * h * 3 / 2] }
    }

    /// BGRA 원본을 쌍선형으로 줄이면서 YUV(BT.601, 제한 범위)로 바꿉니다.
    pub fn fill_from_bgra(&mut self, src: &[u8], sw: usize, sh: usize) {
        let (w, h) = (self.w, self.h);
        // 각 출력 칸이 원본 어디에 해당하는지 (16.16 고정소수)
        let xs: Vec<(usize, u32)> = (0..w)
            .map(|x| {
                let f = (((x as u64 * 2 + 1) * sw as u64 * 65536) / (w as u64 * 2)).saturating_sub(32768);
                let i = ((f >> 16) as usize).min(sw - 1);
                (i, ((f & 0xffff) >> 8) as u32)
            })
            .collect();
        let mut rgb = vec![0u8; w * 3 * 2]; // 두 줄 (색 정보는 2x2 평균이라)
        let n = w * h;
        let (yp, uv) = self.data.split_at_mut(n);
        let (up, vp) = uv.split_at_mut(n / 4);
        for y in 0..h {
            let f = (((y as u64 * 2 + 1) * sh as u64 * 65536) / (h as u64 * 2)).saturating_sub(32768);
            let y0 = ((f >> 16) as usize).min(sh - 1);
            let y1 = (y0 + 1).min(sh - 1);
            let fy = ((f & 0xffff) >> 8) as u32;
            let r0 = &src[y0 * sw * 4..(y0 + 1) * sw * 4];
            let r1 = &src[y1 * sw * 4..(y1 + 1) * sw * 4];
            let line = &mut rgb[(y & 1) * w * 3..((y & 1) + 1) * w * 3];
            for (x, &(x0, fx)) in xs.iter().enumerate() {
                let x1 = (x0 + 1).min(sw - 1);
                for c in 0..3 {
                    let a = r0[x0 * 4 + c] as u32 * (256 - fx) + r0[x1 * 4 + c] as u32 * fx;
                    let b = r1[x0 * 4 + c] as u32 * (256 - fx) + r1[x1 * 4 + c] as u32 * fx;
                    line[x * 3 + c] = ((a * (256 - fy) + b * fy) >> 16) as u8; // B, G, R 순서
                }
                let (b, g, r) = (line[x * 3] as i32, line[x * 3 + 1] as i32, line[x * 3 + 2] as i32);
                yp[y * w + x] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
            }
            if y & 1 == 1 {
                let (l0, l1) = rgb.split_at(w * 3);
                for cx in 0..w / 2 {
                    let mut s = [0i32; 3];
                    for c in 0..3 {
                        s[c] = (l0[cx * 6 + c] as i32 + l0[cx * 6 + 3 + c] as i32 + l1[cx * 6 + c] as i32
                            + l1[cx * 6 + 3 + c] as i32)
                            / 4;
                    }
                    let (b, g, r) = (s[0], s[1], s[2]);
                    let i = (y / 2) * (w / 2) + cx;
                    up[i] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
                    vp[i] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
                }
            }
        }
    }

    /// 마우스 위치에 작은 화살표를 그립니다 (밝기 판만, 흰 몸통 + 검은 테두리).
    pub fn draw_cursor(&mut self, cx: usize, cy: usize) {
        for (dy, row) in ARROW.iter().enumerate() {
            for (dx, ch) in row.chars().enumerate() {
                let (x, y) = (cx + dx, cy + dy);
                if x >= self.w || y >= self.h {
                    continue;
                }
                match ch {
                    'X' => self.data[y * self.w + x] = 16,
                    '.' => self.data[y * self.w + x] = 235,
                    _ => {}
                }
            }
        }
    }
}

/// BGRA를 쌍선형으로 줄입니다 (사진 방식용).
pub fn scale_bgra(src: &[u8], sw: usize, sh: usize, dst: &mut Vec<u8>, w: usize, h: usize) {
    dst.resize(w * h * 4, 0);
    if sw == w && sh == h {
        dst.copy_from_slice(&src[..w * h * 4]);
        return;
    }
    let xs: Vec<(usize, u32)> = (0..w)
        .map(|x| {
            let f = (((x as u64 * 2 + 1) * sw as u64 * 65536) / (w as u64 * 2)).saturating_sub(32768);
            (((f >> 16) as usize).min(sw - 1), ((f & 0xffff) >> 8) as u32)
        })
        .collect();
    for y in 0..h {
        let f = (((y as u64 * 2 + 1) * sh as u64 * 65536) / (h as u64 * 2)).saturating_sub(32768);
        let y0 = ((f >> 16) as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let fy = ((f & 0xffff) >> 8) as u32;
        let r0 = &src[y0 * sw * 4..(y0 + 1) * sw * 4];
        let r1 = &src[y1 * sw * 4..(y1 + 1) * sw * 4];
        let out = &mut dst[y * w * 4..(y + 1) * w * 4];
        for (x, &(x0, fx)) in xs.iter().enumerate() {
            let x1 = (x0 + 1).min(sw - 1);
            for c in 0..3 {
                let a = r0[x0 * 4 + c] as u32 * (256 - fx) + r0[x1 * 4 + c] as u32 * fx;
                let b = r1[x0 * 4 + c] as u32 * (256 - fx) + r1[x1 * 4 + c] as u32 * fx;
                out[x * 4 + c] = ((a * (256 - fy) + b * fy) >> 16) as u8;
            }
            out[x * 4 + 3] = 255;
        }
    }
}

pub fn draw_cursor_bgra(buf: &mut [u8], w: usize, h: usize, cx: usize, cy: usize) {
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.chars().enumerate() {
            let (x, y) = (cx + dx, cy + dy);
            if x >= w || y >= h {
                continue;
            }
            let v = match ch {
                'X' => 0,
                '.' => 255,
                _ => continue,
            };
            let i = (y * w + x) * 4;
            buf[i..i + 3].fill(v);
        }
    }
}

pub fn jpeg(bgra: &[u8], w: usize, h: usize, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(w * h / 4);
    jpeg_encoder::Encoder::new(&mut out, quality).encode(bgra, w as u16, h as u16, jpeg_encoder::ColorType::Bgra)?;
    Ok(out)
}

/// H.264 덩어리에 IDR(키프레임)이 있는지, 있으면 SPS로 만든 코덱 이름(avc1.xxxxxx)
pub fn h264_info(data: &[u8]) -> (bool, Option<String>) {
    let (mut key, mut codec) = (false, None);
    let mut i = 0;
    while i + 3 < data.len() {
        let start = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        let n = i + start;
        if n < data.len() {
            match data[n] & 0x1f {
                5 => key = true,
                7 if n + 3 < data.len() => {
                    codec = Some(format!("avc1.{:02x}{:02x}{:02x}", data[n + 1], data[n + 2], data[n + 3]))
                }
                _ => {}
            }
        }
        i = n;
    }
    (key, codec)
}

pub struct H264 {
    enc: Encoder,
}

impl H264 {
    pub fn new(bitrate_bps: u32, fps: f32) -> Result<Self> {
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(bitrate_bps))
            .max_frame_rate(FrameRate::from_hz(fps))
            .complexity(Complexity::Low)
            .skip_frames(false);
        let enc = Encoder::with_api_config(OpenH264API::from_source(), config)?;
        Ok(Self { enc })
    }

    pub fn force_key(&mut self) {
        self.enc.force_intra_frame();
    }

    pub fn encode(&mut self, frame: &I420) -> Result<Vec<u8>> {
        Ok(self.enc.encode(frame)?.to_vec())
    }
}
