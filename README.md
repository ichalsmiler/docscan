# DocScan — Scan Dokumen ke PDF (Rust)

Aplikasi desktop Windows untuk scan banyak halaman dokumen lalu menyimpannya jadi **satu file PDF**.

## Fitur
- **Scan** langsung dari scanner (WIA: Epson, Canon, HP, dll.). Klik *Scan* (F5) berulang untuk halaman berikutnya.
  - DocScan **menyambung ke scanner sejak aplikasi dibuka** (di latar belakang) dan sambungan itu dipakai terus,
    jadi tidak ada lagi "Establishing connection…" setiap kali scan. Status scanner tampil di pojok kanan bawah
    (ada tombol *Sambung ulang* bila scanner baru dinyalakan/dicolok).
  - **Scan langsung tanpa dialog** (default): resolusi (100–600 dpi) diatur di toolbar; scan selalu berwarna, lalu diolah sesuai pilihan **Warna** (bisa diganti kapan saja tanpa scan ulang).
  - Centang **Dialog scanner** bila butuh pratinjau/pilih area dari dialog driver.
- **Tambah Gambar** (JPG/PNG/BMP/TIFF/WEBP) atau seret file ke jendela.
- Atur urutan halaman (⬆/⬇), putar, hapus.
- Mode per halaman: **Warna (asli)** (bawaan), Abu-abu, **Dokumen (perjelas)** (latar kertas jadi putih, teks jadi tegas), Hitam-putih.
- Simpan PDF: kertas A4 (orientasi otomatis) atau sesuai ukuran gambar (DPI bisa diatur), kualitas JPEG bisa diatur.

- **Scan Baru** (menu File atau toolbar): kosongkan semua halaman untuk dokumen berikutnya;
  bila ada halaman yang belum disimpan, muncul pilihan *Simpan dulu / Buang & mulai baru / Batal*.

### Pintasan keyboard
| Tombol | Aksi |
|---|---|
| Ctrl+N | Scan Baru |
| F5 | Scan halaman |
| Ctrl+O | Tambah gambar |
| Ctrl+S | Simpan PDF |

## Menjalankan
Unduh `docscan.exe` dari halaman [Releases](https://github.com/ichalsmiler/docscan/releases/latest), lalu jalankan — tanpa instalasi.
Saat build sendiri, hasilnya ada di `target\release\docscan.exe`.

Mode baris perintah (tanpa GUI):
```
docscan.exe --pdf hasil.pdf --mode perjelas gambar1.jpg gambar2.jpg
```
`--mode`: `warna`, `abu`, `perjelas`, `bw`. Tambah `--asli` untuk ukuran halaman sesuai gambar.

## Build dari source
```
cargo build --release
```
Catatan untuk toolchain `x86_64-pc-windows-gnu` tanpa MinGW lengkap:
- `Cargo.lock` sengaja mengunci `parking_lot`, `libloading`, `arboard`, `webbrowser` ke versi yang tidak memakai `raw-dylib`
  (yang butuh `dlltool` + assembler). Jangan jalankan `cargo update` tanpa alasan.
- `build.rs` membuat `libshlwapi.a` otomatis memakai `rust-lld` bawaan Rust.
- Jika folder proyek sangat dalam, set `CARGO_TARGET_DIR` ke path pendek (batas 260 karakter Windows).

## Struktur
- `src/main.rs` — GUI (egui/eframe) + mode CLI
- `src/scanner.rs` — akses scanner via WIA/COM di thread tersendiri (sambungan tetap, scan langsung `Item.Transfer`)
- `src/process.rs` — pengolahan gambar (perjelas kontras, Otsu threshold, rotasi)
- `src/pdf.rs` — penulis PDF multi-halaman (JPEG/DCTDecode), tanpa library PDF eksternal
