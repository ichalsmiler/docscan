#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod pdf;
mod process;
mod scanner;

use eframe::egui;
use image::DynamicImage;
use pdf::PageSize;
use process::Mode;
use scanner::{Event, ScanColor, ScanSettings, Scanner};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

const PREVIEW_MAX: u32 = 1000;

struct Page {
    name: String,
    original: DynamicImage,
    /// salinan kecil untuk pratinjau cepat
    small: DynamicImage,
    rotation: u8,
    mode: Mode,
    tex: Option<egui::TextureHandle>,
}

impl Page {
    fn new(name: String, img: DynamicImage, mode: Mode) -> Self {
        let small = if img.width().max(img.height()) > PREVIEW_MAX {
            img.thumbnail(PREVIEW_MAX, PREVIEW_MAX)
        } else {
            img.clone()
        };
        Page { name, original: img, small, rotation: 0, mode, tex: None }
    }

    fn texture(&mut self, ctx: &egui::Context) -> &egui::TextureHandle {
        if self.tex.is_none() {
            let rgba = process::apply(&self.small, self.mode, self.rotation).to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            let ci = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
            self.tex = Some(ctx.load_texture(&self.name, ci, egui::TextureOptions::LINEAR));
        }
        self.tex.as_ref().unwrap()
    }

    fn invalidate(&mut self) {
        self.tex = None;
    }
}

enum Job {
    /// hasil datang lewat `Scanner::poll`
    Scan,
    Save(Receiver<Result<PathBuf, String>>),
}

struct App {
    pages: Vec<Page>,
    selected: Option<usize>,
    default_mode: Mode,
    page_size: PageSize,
    quality: u8,
    dpi: f32,
    status: String,
    job: Option<Job>,
    scan_counter: u32,
    /// ada perubahan yang belum disimpan ke PDF
    dirty: bool,
    /// dialog konfirmasi "Scan Baru" sedang tampil
    confirm_new: bool,
    /// setelah simpan berhasil, langsung mulai dokumen baru
    new_after_save: bool,
    scanner: Option<Scanner>,
    scanner_state: ScannerState,
    scan: ScanSettings,
}

enum ScannerState {
    Connecting,
    Ready(String),
    Offline(String),
}

impl App {
    fn new() -> Self {
        App {
            pages: Vec::new(),
            selected: None,
            default_mode: Mode::Warna,
            page_size: PageSize::A4,
            quality: 85,
            dpi: 200.0,
            status: "Klik \"Scan\" atau \"Tambah Gambar\" (bisa juga seret file ke jendela).".into(),
            job: None,
            scan_counter: 0,
            dirty: false,
            confirm_new: false,
            new_after_save: false,
            scanner: None,
            scanner_state: ScannerState::Connecting,
            scan: ScanSettings { dpi: 200, color: ScanColor::Warna, use_dialog: false },
        }
    }

    /// Menu "Scan Baru": minta konfirmasi bila ada halaman yang belum disimpan.
    fn request_new(&mut self) {
        if self.job.is_some() {
            return;
        }
        if self.pages.is_empty() || !self.dirty {
            self.reset();
        } else {
            self.confirm_new = true;
        }
    }

    fn reset(&mut self) {
        self.pages.clear();
        self.selected = None;
        self.scan_counter = 0;
        self.dirty = false;
        self.confirm_new = false;
        self.new_after_save = false;
        self.status = "Dokumen baru. Klik \"Scan\" untuk halaman pertama.".into();
    }

    fn pick_images(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .add_filter("Gambar", &["jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp"])
            .pick_files()
        {
            for f in files {
                self.add_file(&f);
            }
        }
    }

    fn add_file(&mut self, path: &std::path::Path) {
        match process::load_image(path) {
            Ok(img) => {
                let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                self.pages.push(Page::new(name, img, self.default_mode));
                self.selected = Some(self.pages.len() - 1);
                self.dirty = true;
                self.status = format!("Ditambahkan: {} (total {} halaman)", path.display(), self.pages.len());
            }
            Err(e) => self.status = format!("Gagal membuka {}: {e}", path.display()),
        }
    }

    fn start_scan(&mut self) {
        self.scan_counter += 1;
        let out = std::env::temp_dir().join(format!("docscan_{}_{}.png", std::process::id(), self.scan_counter));
        let Some(sc) = &self.scanner else { return };
        // Selalu pindai berwarna: mode halaman diterapkan belakangan, jadi bisa diganti kapan saja
        self.scan.color = ScanColor::Warna;
        sc.scan(out, self.scan);
        self.job = Some(Job::Scan);
        self.status = match (&self.scanner_state, self.scan.use_dialog) {
            (ScannerState::Connecting, _) => "Menunggu scanner selesai tersambung, lalu memindai...".into(),
            (_, true) => "Membuka dialog scanner...".into(),
            (_, false) => format!("Memindai ({} dpi, {})...", self.scan.dpi, self.default_mode.label()),
        };
    }

    fn poll_scanner(&mut self) {
        let Some(sc) = &self.scanner else { return };
        let mut events = Vec::new();
        while let Some(e) = sc.poll() {
            events.push(e);
        }
        for e in events {
            match e {
                Event::Connecting => self.scanner_state = ScannerState::Connecting,
                Event::Connected(n) => self.scanner_state = ScannerState::Ready(n),
                Event::Offline(m) => self.scanner_state = ScannerState::Offline(m),
                Event::ScanDone(res) => {
                    if matches!(self.job, Some(Job::Scan)) {
                        self.job = None;
                    }
                    self.scan_done(res);
                }
            }
        }
    }

    fn scan_done(&mut self, res: Result<Option<PathBuf>, String>) {
        match res {
            Ok(Some(p)) => {
                match process::load_image(&p) {
                    Ok(img) => {
                        let name = format!("Scan {}", self.scan_counter);
                        self.pages.push(Page::new(name, img, self.default_mode));
                        self.selected = Some(self.pages.len() - 1);
                        self.dirty = true;
                        self.status = format!(
                            "Scan berhasil. Total {} halaman. Klik \"Scan\" (F5) lagi untuk halaman berikutnya.",
                            self.pages.len()
                        );
                    }
                    Err(e) => self.status = format!("Hasil scan tidak bisa dibaca: {e}"),
                }
                let _ = std::fs::remove_file(&p);
            }
            Ok(None) => self.status = "Scan dibatalkan.".into(),
            Err(e) => self.status = e,
        }
    }

    fn start_save(&mut self) {
        if self.pages.is_empty() {
            self.status = "Belum ada halaman.".into();
            return;
        }
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Simpan sebagai PDF")
            .set_file_name("hasil_scan.pdf")
            .add_filter("PDF", &["pdf"])
            .save_file()
        else {
            return;
        };
        if path.extension().map(|e| !e.eq_ignore_ascii_case("pdf")).unwrap_or(true) {
            path.set_extension("pdf");
        }
        let jobs: Vec<(DynamicImage, Mode, u8)> =
            self.pages.iter().map(|p| (p.original.clone(), p.mode, p.rotation)).collect();
        let opt = pdf::Options { page_size: self.page_size, jpeg_quality: self.quality, dpi: self.dpi };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let imgs: Vec<DynamicImage> = jobs.iter().map(|(img, m, r)| process::apply(img, *m, *r)).collect();
            let _ = tx.send(pdf::write_pdf(&path, &imgs, &opt).map(|_| path));
        });
        self.job = Some(Job::Save(rx));
        self.status = format!("Menyimpan {} halaman ke PDF...", self.pages.len());
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        match job {
            Job::Scan => {}
            Job::Save(rx) => {
                if let Ok(res) = rx.try_recv() {
                    self.job = None;
                    match res {
                        Ok(p) => {
                            self.dirty = false;
                            if self.new_after_save {
                                self.reset();
                            }
                            self.status = format!("Tersimpan: {}", p.display());
                        }
                        Err(e) => {
                            self.new_after_save = false;
                            self.status = e;
                        }
                    }
                }
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_scanner();
        self.poll_job();
        let busy = self.job.is_some();
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }

        // Seret & lepas file gambar ke jendela
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        for p in dropped {
            self.add_file(&p);
        }

        // ---------- Pintasan keyboard ----------
        let (k_new, k_scan, k_open, k_save) = ctx.input_mut(|i| {
            use egui::{Key, KeyboardShortcut, Modifiers};
            (
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::N)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::NONE, Key::F5)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::O)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S)),
            )
        });
        if !busy && !self.confirm_new {
            if k_new {
                self.request_new();
            } else if k_scan {
                self.start_scan();
            } else if k_open {
                self.pick_images();
            } else if k_save && !self.pages.is_empty() {
                self.start_save();
            }
        }

        // ---------- Menu ----------
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.add_enabled(!busy, egui::Button::new("📄 Scan Baru").shortcut_text("Ctrl+N")).clicked() {
                        ui.close_menu();
                        self.request_new();
                    }
                    ui.separator();
                    if ui.add_enabled(!busy, egui::Button::new("📠 Scan Halaman").shortcut_text("F5")).clicked() {
                        ui.close_menu();
                        self.start_scan();
                    }
                    if ui.add_enabled(!busy, egui::Button::new("🖼 Tambah Gambar…").shortcut_text("Ctrl+O")).clicked() {
                        ui.close_menu();
                        self.pick_images();
                    }
                    ui.separator();
                    let can_save = !busy && !self.pages.is_empty();
                    if ui.add_enabled(can_save, egui::Button::new("💾 Simpan PDF…").shortcut_text("Ctrl+S")).clicked() {
                        ui.close_menu();
                        self.start_save();
                    }
                    ui.separator();
                    if ui.button("Keluar").clicked() {
                        ui.close_menu();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        });

        // ---------- Dialog konfirmasi Scan Baru ----------
        if self.confirm_new {
            let mut choice = 0; // 1 simpan dulu, 2 buang, 3 batal
            egui::Window::new("Scan Baru")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Ada {} halaman yang belum disimpan ke PDF.\nSimpan dulu sebelum memulai dokumen baru?",
                        self.pages.len()
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("💾 Simpan dulu").clicked() {
                            choice = 1;
                        }
                        if ui.button("🗑 Buang & mulai baru").clicked() {
                            choice = 2;
                        }
                        if ui.button("Batal").clicked() {
                            choice = 3;
                        }
                    });
                });
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                choice = 3;
            }
            match choice {
                1 => {
                    self.confirm_new = false;
                    self.new_after_save = true;
                    self.start_save();
                    if self.job.is_none() {
                        // dialog simpan dibatalkan
                        self.new_after_save = false;
                    }
                }
                2 => self.reset(),
                3 => self.confirm_new = false,
                _ => {}
            }
        }

        // ---------- Toolbar ----------
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("📄 Scan Baru"))
                    .on_hover_text("Kosongkan semua halaman dan mulai dokumen baru (Ctrl+N)")
                    .clicked()
                {
                    self.request_new();
                }
                if ui.add_enabled(!busy, egui::Button::new("📠 Scan")).on_hover_text("Scan satu halaman dari scanner (F5)").clicked() {
                    self.start_scan();
                }
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("scandpi")
                        .width(80.0)
                        .selected_text(format!("{} dpi", self.scan.dpi))
                        .show_ui(ui, |ui| {
                            for d in [100, 150, 200, 300, 600] {
                                ui.selectable_value(&mut self.scan.dpi, d, format!("{d} dpi"));
                            }
                        })
                        .response
                        .on_hover_text("Resolusi scan. 200 dpi cukup untuk dokumen; makin tinggi makin lambat.");
                    ui.checkbox(&mut self.scan.use_dialog, "Dialog scanner").on_hover_text(
                        "Tampilkan dialog driver scanner (pratinjau, pilih area). \nMatikan untuk scan langsung tanpa dialog (paling cepat).",
                    );
                });
                if ui.add_enabled(!busy, egui::Button::new("🖼 Tambah Gambar")).clicked() {
                    self.pick_images();
                }
                ui.separator();
                ui.label("Warna:");
                egui::ComboBox::from_id_salt("defmode")
                    .selected_text(self.default_mode.label())
                    .show_ui(ui, |ui| {
                        for m in Mode::ALL {
                            ui.selectable_value(&mut self.default_mode, m, m.label());
                        }
                    })
                    .response
                    .on_hover_text("Tampilan untuk halaman baru. Scan selalu berwarna,
jadi pilihan ini bisa diganti kapan saja (pakai \"Terapkan ke semua\").");
                if ui.button("Terapkan ke semua").clicked() {
                    for p in &mut self.pages {
                        p.mode = self.default_mode;
                        p.invalidate();
                    }
                    self.dirty |= !self.pages.is_empty();
                }
                ui.separator();
                ui.label("Kertas:");
                egui::ComboBox::from_id_salt("pagesize")
                    .selected_text(self.page_size.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.page_size, PageSize::A4, PageSize::A4.label());
                        ui.selectable_value(&mut self.page_size, PageSize::Asli, PageSize::Asli.label());
                    });
                if self.page_size == PageSize::Asli {
                    ui.add(egui::DragValue::new(&mut self.dpi).range(50.0..=1200.0).suffix(" dpi"));
                }
                ui.label("Kualitas:");
                ui.add(egui::Slider::new(&mut self.quality, 30..=100));
                ui.separator();
                let save = egui::Button::new(egui::RichText::new("💾 Simpan PDF").strong());
                if ui.add_enabled(!busy && !self.pages.is_empty(), save).clicked() {
                    self.start_save();
                }
            });
            ui.add_space(4.0);
        });

        // ---------- Status bar ----------
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if busy {
                    ui.spinner();
                }
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{} halaman", self.pages.len()));
                    ui.separator();
                    let mut reconnect = false;
                    match &self.scanner_state {
                        ScannerState::Connecting => {
                            ui.label("Menyambung ke scanner...");
                            ui.spinner();
                        }
                        ScannerState::Ready(n) => {
                            ui.colored_label(egui::Color32::from_rgb(40, 160, 70), format!("✔ {n} siap"));
                        }
                        ScannerState::Offline(m) => {
                            reconnect = ui.add_enabled(!busy, egui::Button::new("🔌 Sambung ulang").small()).clicked();
                            ui.colored_label(egui::Color32::from_rgb(200, 120, 0), "⚠ Scanner belum tersambung")
                                .on_hover_text(m);
                        }
                    }
                    if reconnect {
                        if let Some(sc) = &self.scanner {
                            sc.reconnect();
                        }
                    }
                });
            });
        });

        // ---------- Daftar halaman ----------
        let mut action: Option<(usize, &'static str)> = None;
        egui::SidePanel::left("pages").resizable(true).default_width(230.0).show(ctx, |ui| {
            ui.heading("Halaman");
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let n = self.pages.len();
                for i in 0..n {
                    let selected = self.selected == Some(i);
                    let tex = self.pages[i].texture(ctx).clone();
                    let ts = tex.size_vec2();
                    let scale = (180.0 / ts.x).min(180.0 / ts.y);
                    ui.horizontal(|ui| {
                        ui.label(format!("{}.", i + 1));
                        let btn = egui::ImageButton::new((tex.id(), ts * scale)).selected(selected);
                        if ui.add(btn).clicked() {
                            self.selected = Some(i);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        if ui.add_enabled(i > 0, egui::Button::new("⬆").small()).on_hover_text("Naikkan").clicked() {
                            action = Some((i, "up"));
                        }
                        if ui.add_enabled(i + 1 < n, egui::Button::new("⬇").small()).on_hover_text("Turunkan").clicked() {
                            action = Some((i, "down"));
                        }
                        if ui.small_button("⟳").on_hover_text("Putar 90°").clicked() {
                            action = Some((i, "rot"));
                        }
                        if ui.small_button("🗑").on_hover_text("Hapus").clicked() {
                            action = Some((i, "del"));
                        }
                    });
                    ui.add_space(6.0);
                }
                if n == 0 {
                    ui.weak("Belum ada halaman.");
                }
            });
        });

        if let Some((i, a)) = action {
            self.dirty = true;
            match a {
                "up" => {
                    self.pages.swap(i, i - 1);
                    self.selected = Some(i - 1);
                }
                "down" => {
                    self.pages.swap(i, i + 1);
                    self.selected = Some(i + 1);
                }
                "rot" => {
                    let p = &mut self.pages[i];
                    p.rotation = (p.rotation + 1) % 4;
                    p.invalidate();
                }
                "del" => {
                    self.pages.remove(i);
                    self.selected = if self.pages.is_empty() { None } else { Some(i.min(self.pages.len() - 1)) };
                }
                _ => {}
            }
        }

        // ---------- Pratinjau ----------
        egui::CentralPanel::default().show(ctx, |ui| {
            let Some(i) = self.selected.filter(|&i| i < self.pages.len()) else {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        egui::RichText::new("Scan dokumen atau tambahkan gambar.\nSemua halaman akan disimpan dalam satu file PDF.")
                            .size(18.0),
                    );
                });
                return;
            };
            ui.horizontal(|ui| {
                ui.strong(format!("Halaman {} — {}", i + 1, self.pages[i].name));
                ui.separator();
                let mut mode = self.pages[i].mode;
                egui::ComboBox::from_id_salt("pagemode").selected_text(mode.label()).show_ui(ui, |ui| {
                    for m in Mode::ALL {
                        ui.selectable_value(&mut mode, m, m.label());
                    }
                });
                if mode != self.pages[i].mode {
                    self.pages[i].mode = mode;
                    self.pages[i].invalidate();
                    self.dirty = true;
                }
                if ui.button("⟲ Kiri").clicked() {
                    self.pages[i].rotation = (self.pages[i].rotation + 3) % 4;
                    self.pages[i].invalidate();
                    self.dirty = true;
                }
                if ui.button("⟳ Kanan").clicked() {
                    self.pages[i].rotation = (self.pages[i].rotation + 1) % 4;
                    self.pages[i].invalidate();
                    self.dirty = true;
                }
                let o = &self.pages[i].original;
                ui.weak(format!("{}×{} px", o.width(), o.height()));
            });
            ui.separator();
            let tex = self.pages[i].texture(ctx).clone();
            let avail = ui.available_size();
            let ts = tex.size_vec2();
            let scale = (avail.x / ts.x).min(avail.y / ts.y);
            ui.centered_and_justified(|ui| {
                ui.add(egui::Image::new((tex.id(), ts * scale)));
            });
        });
    }
}

/// Mode baris perintah (tanpa GUI), berguna untuk otomatisasi:
/// docscan --pdf hasil.pdf [--mode warna|abu|perjelas|bw] [--asli] gambar1 gambar2 ...
fn run_cli(args: Vec<String>) -> Result<(), String> {
    let mut out: Option<PathBuf> = None;
    let mut mode = Mode::Perjelas;
    let mut size = PageSize::A4;
    let mut files = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--pdf" => out = it.next().map(PathBuf::from),
            "--mode" => mode = it.next().and_then(|m| Mode::parse(&m)).ok_or("mode tidak dikenal")?,
            "--asli" => size = PageSize::Asli,
            _ => files.push(PathBuf::from(a)),
        }
    }
    let out = out.ok_or("butuh --pdf <file>")?;
    let mut imgs = Vec::new();
    for f in &files {
        let img = process::load_image(f).map_err(|e| format!("{}: {e}", f.display()))?;
        imgs.push(process::apply(&img, mode, 0));
    }
    pdf::write_pdf(&out, &imgs, &pdf::Options { page_size: size, jpeg_quality: 85, dpi: 200.0 })
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.len() == 3 && args[0] == "--wia-convert" {
        let r = scanner::convert_file(std::path::Path::new(&args[1]), std::path::Path::new(&args[2]));
        if let Err(e) = r {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    #[cfg(windows)]
    if args.first().map(|a| a == "--scan-test").unwrap_or(false) && args.len() >= 2 {
        let s = ScanSettings {
            dpi: args.get(2).and_then(|d| d.parse().ok()).unwrap_or(200),
            color: ScanColor::Warna,
            use_dialog: args.get(3).map(|a| a == "dialog").unwrap_or(false),
        };
        match scanner::scan_once(std::path::Path::new(&args[1]), s) {
            Ok(r) => eprintln!("OK {r:?}"),
            Err(e) => {
                eprintln!("Error: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--pdf") {
        if let Err(e) = run_cli(args) {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DocScan — Scan Dokumen ke PDF")
            .with_inner_size([1280.0, 800.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // File gambar yang diberikan sebagai argumen (mis. diseret ke ikon exe) langsung dibuka
    let mut app = App::new();
    for a in &args {
        app.add_file(std::path::Path::new(a));
    }
    eframe::run_native(
        "DocScan",
        options,
        Box::new(move |cc| {
            // Sambung ke scanner di latar belakang sejak aplikasi dibuka
            let ctx = cc.egui_ctx.clone();
            app.scanner = Some(Scanner::start(move || ctx.request_repaint()));
            Ok(Box::new(app))
        }),
    )
}
