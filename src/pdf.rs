//! Penulis PDF minimal: setiap halaman berisi satu gambar JPEG (DCTDecode).
//! Tanpa dependensi tambahan, hasilnya PDF 1.4 standar.

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ExtendedColorType};
use std::io::Write;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageSize {
    /// A4, orientasi mengikuti gambar, gambar dipaskan dengan margin kecil.
    A4,
    /// Ukuran halaman = ukuran gambar pada DPI tertentu.
    Asli,
}

impl PageSize {
    pub fn label(self) -> &'static str {
        match self {
            PageSize::A4 => "A4",
            PageSize::Asli => "Sesuai gambar",
        }
    }
}

pub struct Options {
    pub page_size: PageSize,
    pub jpeg_quality: u8,
    /// DPI yang diasumsikan untuk PageSize::Asli.
    pub dpi: f32,
}

const A4_W: f32 = 595.28;
const A4_H: f32 = 841.89;
const MARGIN: f32 = 14.0;

pub fn write_pdf(path: &Path, pages: &[DynamicImage], opt: &Options) -> Result<(), String> {
    if pages.is_empty() {
        return Err("Tidak ada halaman untuk disimpan".into());
    }
    let mut out: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new(); // offset objek ke-1..n
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let n = pages.len();
    // Nomor objek: 1 catalog, 2 pages, lalu per halaman: page, image, content.
    let page_obj = |i: usize| 3 + 3 * i;

    let begin = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, num: usize| {
        debug_assert_eq!(offsets.len() + 1, num);
        offsets.push(out.len());
        write!(out, "{num} 0 obj\n").unwrap();
    };

    begin(&mut out, &mut offsets, 1);
    out.extend_from_slice(b"<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    begin(&mut out, &mut offsets, 2);
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", page_obj(i))).collect();
    write!(out, "<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n", kids.join(" "), n).unwrap();

    for (i, img) in pages.iter().enumerate() {
        let (pn, imn, cn) = (page_obj(i), page_obj(i) + 1, page_obj(i) + 2);
        let (w, h) = (img.width(), img.height());

        // Encode JPEG (abu-abu bila gambar 1 kanal -> file lebih kecil)
        let gray = matches!(img, DynamicImage::ImageLuma8(_));
        let mut jpg = Vec::new();
        {
            let mut enc = JpegEncoder::new_with_quality(&mut jpg, opt.jpeg_quality.clamp(10, 100));
            if gray {
                let g = img.to_luma8();
                enc.encode(g.as_raw(), w, h, ExtendedColorType::L8)
            } else {
                let rgb = img.to_rgb8();
                enc.encode(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
            }
            .map_err(|e| format!("Gagal encode JPEG halaman {}: {e}", i + 1))?;
        }

        // Tata letak halaman
        let (pw, ph, dx, dy, dw, dh) = match opt.page_size {
            PageSize::Asli => {
                let s = 72.0 / opt.dpi.max(1.0);
                let (pw, ph) = (w as f32 * s, h as f32 * s);
                (pw, ph, 0.0, 0.0, pw, ph)
            }
            PageSize::A4 => {
                let (pw, ph) = if w > h { (A4_H, A4_W) } else { (A4_W, A4_H) };
                let (aw, ah) = (pw - 2.0 * MARGIN, ph - 2.0 * MARGIN);
                let s = (aw / w as f32).min(ah / h as f32);
                let (dw, dh) = (w as f32 * s, h as f32 * s);
                (pw, ph, (pw - dw) / 2.0, (ph - dh) / 2.0, dw, dh)
            }
        };

        begin(&mut out, &mut offsets, pn);
        write!(
            out,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] \
             /Resources << /XObject << /Im0 {imn} 0 R >> >> /Contents {cn} 0 R >>\nendobj\n"
        )
        .unwrap();

        begin(&mut out, &mut offsets, imn);
        write!(
            out,
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /{} \
             /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            if gray { "DeviceGray" } else { "DeviceRGB" },
            jpg.len()
        )
        .unwrap();
        out.extend_from_slice(&jpg);
        out.extend_from_slice(b"\nendstream\nendobj\n");

        let content = format!("q\n{dw:.2} 0 0 {dh:.2} {dx:.2} {dy:.2} cm\n/Im0 Do\nQ\n");
        begin(&mut out, &mut offsets, cn);
        write!(out, "<< /Length {} >>\nstream\n{content}endstream\nendobj\n", content.len()).unwrap();
    }

    let xref_pos = out.len();
    write!(out, "xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).unwrap();
    for off in &offsets {
        write!(out, "{off:010} 00000 n \n").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
        offsets.len() + 1
    )
    .unwrap();

    std::fs::write(path, out).map_err(|e| format!("Gagal menulis {}: {e}", path.display()))
}
