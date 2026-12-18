//! Pengolahan gambar hasil scan: rotasi, abu-abu, perjelas kontras, hitam-putih.

use image::{DynamicImage, GrayImage, Luma};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Warna,
    AbuAbu,
    Perjelas,
    HitamPutih,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Warna, Mode::AbuAbu, Mode::Perjelas, Mode::HitamPutih];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Warna => "Warna (asli)",
            Mode::AbuAbu => "Abu-abu",
            Mode::Perjelas => "Dokumen (perjelas)",
            Mode::HitamPutih => "Hitam-putih",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        match s.to_ascii_lowercase().as_str() {
            "warna" | "color" => Some(Mode::Warna),
            "abu" | "gray" | "grey" => Some(Mode::AbuAbu),
            "perjelas" | "doc" | "enhance" => Some(Mode::Perjelas),
            "bw" | "hitamputih" => Some(Mode::HitamPutih),
            _ => None,
        }
    }
}

/// Buka gambar dengan mendeteksi format dari isi file (bukan dari ekstensi),
/// karena driver scanner kadang menyimpan BMP/JPEG/TIFF walau namanya .png.
pub fn load_image(path: &std::path::Path) -> Result<DynamicImage, String> {
    let mut reader = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| e.to_string())?;
    if reader.format().is_none() {
        return Err("format gambar tidak dikenali".into());
    }
    reader.no_limits();
    reader.decode().map_err(|e| e.to_string())
}

/// Terapkan rotasi (kelipatan 90°, searah jarum jam) lalu mode warna.
pub fn apply(img: &DynamicImage, mode: Mode, rotation: u8) -> DynamicImage {
    let img = match rotation % 4 {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img.clone(),
    };
    match mode {
        Mode::Warna => DynamicImage::ImageRgb8(img.to_rgb8()),
        Mode::AbuAbu => DynamicImage::ImageLuma8(img.to_luma8()),
        Mode::Perjelas => DynamicImage::ImageLuma8(enhance(&img.to_luma8())),
        Mode::HitamPutih => {
            let g = enhance(&img.to_luma8());
            let t = otsu(&g);
            let mut out = g;
            for p in out.pixels_mut() {
                p.0[0] = if p.0[0] > t { 255 } else { 0 };
            }
            DynamicImage::ImageLuma8(out)
        }
    }
}

fn histogram(g: &GrayImage) -> [u64; 256] {
    let mut h = [0u64; 256];
    for p in g.pixels() {
        h[p.0[0] as usize] += 1;
    }
    h
}

/// Regangkan kontras: titik hitam di persentil 1%, kertas (putih) di persentil 90%.
/// Latar kertas yang kusam/kekuningan jadi putih bersih, teks jadi lebih pekat.
fn enhance(g: &GrayImage) -> GrayImage {
    let h = histogram(g);
    let total: u64 = h.iter().sum();
    if total == 0 {
        return g.clone();
    }
    let pct = |frac: f64| -> u8 {
        let target = (total as f64 * frac) as u64;
        let mut acc = 0;
        for (i, &c) in h.iter().enumerate() {
            acc += c;
            if acc >= target {
                return i as u8;
            }
        }
        255
    };
    let lo = pct(0.01) as f32;
    let hi = pct(0.90) as f32;
    if hi - lo < 16.0 {
        return g.clone();
    }
    let mut lut = [0u8; 256];
    for (i, v) in lut.iter_mut().enumerate() {
        let x = ((i as f32 - lo) / (hi - lo)).clamp(0.0, 1.0);
        // sedikit gamma agar teks tipis tetap terbaca
        *v = (x.powf(1.4) * 255.0).round() as u8;
    }
    let mut out = g.clone();
    for p in out.pixels_mut() {
        *p = Luma([lut[p.0[0] as usize]]);
    }
    out
}

/// Ambang batas otomatis metode Otsu.
fn otsu(g: &GrayImage) -> u8 {
    let h = histogram(g);
    let total: u64 = h.iter().sum();
    let sum_all: f64 = h.iter().enumerate().map(|(i, &c)| i as f64 * c as f64).sum();
    let (mut w_b, mut sum_b, mut best, mut thr) = (0u64, 0f64, 0f64, 127u8);
    for t in 0..256 {
        w_b += h[t];
        if w_b == 0 {
            continue;
        }
        let w_f = total - w_b;
        if w_f == 0 {
            break;
        }
        sum_b += t as f64 * h[t] as f64;
        let m_b = sum_b / w_b as f64;
        let m_f = (sum_all - sum_b) / w_f as f64;
        let between = w_b as f64 * w_f as f64 * (m_b - m_f).powi(2);
        if between > best {
            best = between;
            thr = t as u8;
        }
    }
    thr
}
