// 화면(BGRA) → 크기 줄이기 → 마우스 커서 그리기 → JPEG (H.264는 h264.rs)
use anyhow::Result;

const ARROW: [&str; 12] = [
    "X", "XX", "X.X", "X..X", "X...X", "X....X", "X.....X", "X..XXXX", "X.X.X", "XX X.X", "X   X.X", "     XX",
];

/// 보낼 크기 (짝수). 세로 max_h(예: 720p → 720)에 맞춥니다. 원래보다 크게 하지는 않습니다.
pub fn out_size(sw: usize, sh: usize, max_h: usize) -> (usize, usize) {
    let (w, h) = if sh > max_h { ((sw * max_h + sh / 2) / sh, max_h) } else { (sw, sh) };
    (w.max(2) & !1, h.max(2) & !1)
}

/// 가로세로 절반으로 (2x2 평균)
fn halve(src: &[u8], sw: usize, sh: usize) -> (Vec<u8>, usize, usize) {
    let (w, h) = (sw / 2, sh / 2);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let r0 = &src[(y * 2) * sw * 4..];
        let r1 = &src[(y * 2 + 1) * sw * 4..];
        for x in 0..w {
            for c in 0..4 {
                let i = x * 8 + c;
                out[(y * w + x) * 4 + c] =
                    ((r0[i] as u32 + r0[i + 4] as u32 + r1[i] as u32 + r1[i + 4] as u32 + 2) / 4) as u8;
            }
        }
    }
    (out, w, h)
}

/// BGRA를 줄입니다. 많이 줄일 때는 먼저 절반씩 평균내서 (글자가 깨지지 않게), 나머지는 쌍선형으로.
pub fn scale_bgra(src: &[u8], sw: usize, sh: usize, dst: &mut Vec<u8>, w: usize, h: usize) {
    if sw >= w * 2 && sh >= h * 2 && w > 0 {
        let (mut buf, mut bw, mut bh) = halve(src, sw, sh);
        while bw >= w * 2 && bh >= h * 2 {
            let r = halve(&buf, bw, bh);
            (buf, bw, bh) = r;
        }
        return scale_bgra(&buf, bw, bh, dst, w, h);
    }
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

/// 마우스 위치에 화살표 (흰 몸통 + 검은 테두리). scale: 1 = 12px 높이
pub fn draw_cursor_bgra(buf: &mut [u8], w: usize, h: usize, cx: usize, cy: usize, scale: usize) {
    let s = scale.max(1);
    for (dy, row) in ARROW.iter().enumerate() {
        for (dx, ch) in row.chars().enumerate() {
            let v = match ch {
                'X' => 0,
                '.' => 255,
                _ => continue,
            };
            for sy in 0..s {
                for sx in 0..s {
                    let (x, y) = (cx + dx * s + sx, cy + dy * s + sy);
                    if x < w && y < h {
                        let i = (y * w + x) * 4;
                        buf[i..i + 3].fill(v);
                    }
                }
            }
        }
    }
}

pub fn jpeg(bgra: &[u8], w: usize, h: usize, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(w * h / 4);
    jpeg_encoder::Encoder::new(&mut out, quality).encode(bgra, w as u16, h as u16, jpeg_encoder::ColorType::Bgra)?;
    Ok(out)
}
