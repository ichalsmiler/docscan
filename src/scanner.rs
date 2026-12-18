//! Akses scanner lewat Windows Image Acquisition (WIA), langsung lewat COM (tanpa PowerShell).
//!
//! Semua urusan scanner berjalan di satu thread pekerja (`Scanner`):
//! - begitu aplikasi dibuka, thread ini langsung menyambung ke scanner di latar belakang;
//! - sambungan (objek `WIA.Device`) disimpan, jadi tiap klik Scan tidak perlu menyambung ulang;
//! - mode cepat: scan langsung (`Item.Transfer`) memakai resolusi & warna dari DocScan, tanpa dialog;
//! - mode dialog: dialog driver (mis. Epson) untuk pratinjau/pilih area, tetap memakai sambungan yang ada.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

const FORMAT_PNG: &str = "{B96B3CAF-0728-11D3-9D7B-0000F81EF32E}";

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScanColor {
    Warna,
    AbuAbu,
    HitamPutih,
}

impl ScanColor {
    /// Nilai WIA_IPS_CUR_INTENT
    #[cfg_attr(not(windows), allow(dead_code))]
    fn intent(self) -> i32 {
        match self {
            ScanColor::Warna => 1,
            ScanColor::AbuAbu => 2,
            ScanColor::HitamPutih => 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ScanSettings {
    pub dpi: i32,
    pub color: ScanColor,
    /// tampilkan dialog driver scanner (pratinjau, pilih area)
    pub use_dialog: bool,
}

pub enum Event {
    Connecting,
    Connected(String),
    /// gagal menyambung / tidak ada scanner
    Offline(String),
    /// hasil scan: Ok(Some) = file gambar, Ok(None) = dibatalkan
    ScanDone(Result<Option<PathBuf>, String>),
}

enum Cmd {
    Connect,
    Scan(PathBuf, ScanSettings),
}

pub struct Scanner {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
}

impl Scanner {
    /// Jalankan thread scanner dan langsung mulai menyambung.
    /// `wake` dipanggil setiap ada kabar baru (untuk me-repaint GUI).
    pub fn start(wake: impl Fn() + Send + 'static) -> Scanner {
        let (tx, cmd_rx) = channel::<Cmd>();
        let (ev_tx, rx) = channel::<Event>();
        std::thread::spawn(move || {
            let send = |e: Event| {
                let _ = ev_tx.send(e);
                wake();
            };
            worker(cmd_rx, &send);
        });
        let _ = tx.send(Cmd::Connect);
        Scanner { tx, rx }
    }

    pub fn reconnect(&self) {
        let _ = self.tx.send(Cmd::Connect);
    }

    pub fn scan(&self, out: PathBuf, s: ScanSettings) {
        let _ = self.tx.send(Cmd::Scan(out, s));
    }

    pub fn poll(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

#[cfg(not(windows))]
fn worker(rx: Receiver<Cmd>, send: &dyn Fn(Event)) {
    send(Event::Offline("Scan hanya didukung di Windows".into()));
    while let Ok(cmd) = rx.recv() {
        if let Cmd::Scan(..) = cmd {
            send(Event::ScanDone(Err("Scan hanya didukung di Windows".into())));
        }
    }
}

#[cfg(windows)]
fn worker(rx: Receiver<Cmd>, send: &dyn Fn(Event)) {
    com::worker(rx, send)
}

/// Scan satu halaman tanpa GUI (untuk pengujian): docscan --scan-test out.png [dpi] [dialog]
#[cfg(windows)]
pub fn scan_once(out: &std::path::Path, s: ScanSettings) -> Result<Option<PathBuf>, String> {
    com::scan_once(out, s)
}

#[cfg(windows)]
pub use com::convert_file;

#[cfg(windows)]
mod com {
    use super::{Cmd, Event, ScanSettings, FORMAT_PNG};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::Receiver;
    use std::time::Instant;
    use windows::core::{Interface, BSTR, GUID, HSTRING, IUnknown, PCWSTR, VARIANT};
    use windows::Win32::System::Com::{
        CLSIDFromProgID, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
        DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO,
    };
    use windows::Win32::System::Ole::DISPID_PROPERTYPUT;
    use windows::Win32::System::Variant::{VariantChangeType, VAR_CHANGE_FLAGS, VT_DISPATCH, VT_UNKNOWN};

    type R<T> = windows::core::Result<T>;

    const LOCALE_USER_DEFAULT: u32 = 0x0400;
    const WIA_S_NO_DEVICE_AVAILABLE: i32 = 0x8021_0015u32 as i32;
    const WIA_ERROR_OFFLINE: i32 = 0x8021_0005u32 as i32;
    const WIA_ERROR_BUSY: i32 = 0x8021_0006u32 as i32;
    const WIA_ERROR_PAPER_EMPTY: i32 = 0x8021_0003u32 as i32;
    const WIA_ERROR_PAPER_JAM: i32 = 0x8021_0002u32 as i32;
    const WIA_ERROR_COVER_OPEN: i32 = 0x8021_0016u32 as i32;

    // ID properti WIA
    const P_INTENT: &str = "6146";
    const P_XRES: &str = "6147";
    const P_YRES: &str = "6148";
    const P_XPOS: &str = "6149";
    const P_YPOS: &str = "6150";
    const P_XEXT: &str = "6151";
    const P_YEXT: &str = "6152";

    fn debug() -> bool {
        std::env::var_os("DOCSCAN_DEBUG").is_some()
    }

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    fn get_mg(e: &windows::core::Error) -> String {
        match e.code().0 {
            WIA_S_NO_DEVICE_AVAILABLE => "Tidak ada scanner yang terdeteksi. Pastikan scanner menyala, tersambung, dan drivernya terpasang.".into(),
            WIA_ERROR_OFFLINE => "Scanner sedang offline/tidak tersambung.".into(),
            WIA_ERROR_BUSY => "Scanner sedang sibuk, coba lagi sebentar.".into(),
            WIA_ERROR_PAPER_EMPTY => "Tidak ada kertas di pengumpan (ADF).".into(),
            WIA_ERROR_PAPER_JAM => "Kertas macet di scanner.".into(),
            WIA_ERROR_COVER_OPEN => "Tutup scanner terbuka.".into(),
            _ => format!("{} (0x{:08X})", e.message(), e.code().0),
        }
    }

    /// Kesalahan yang tidak akan beres dengan menyambung ulang.
    fn is_user_error(e: &windows::core::Error) -> bool {
        matches!(e.code().0, WIA_ERROR_BUSY | WIA_ERROR_PAPER_EMPTY | WIA_ERROR_PAPER_JAM | WIA_ERROR_COVER_OPEN)
    }

    unsafe fn create(progid: &str) -> R<IDispatch> {
        let clsid = CLSIDFromProgID(&HSTRING::from(progid))?;
        CoCreateInstance(&clsid, None, CLSCTX_ALL)
    }

    /// Panggil method/properti lewat IDispatch (late binding, seperti VBScript).
    unsafe fn call(obj: &IDispatch, name: &str, flags: DISPATCH_FLAGS, args: Vec<VARIANT>) -> R<VARIANT> {
        let wname = HSTRING::from(name);
        let names = [PCWSTR(wname.as_ptr())];
        let mut id = 0i32;
        obj.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, LOCALE_USER_DEFAULT, &mut id)?;

        let mut args = args;
        args.reverse(); // IDispatch menerima argumen dalam urutan terbalik
        let mut named = DISPID_PROPERTYPUT;
        let is_put = flags == DISPATCH_PROPERTYPUT;
        let params = DISPPARAMS {
            rgvarg: if args.is_empty() { std::ptr::null_mut() } else { args.as_mut_ptr() },
            rgdispidNamedArgs: if is_put { &mut named } else { std::ptr::null_mut() },
            cArgs: args.len() as u32,
            cNamedArgs: if is_put { 1 } else { 0 },
        };
        let mut result = VARIANT::default();
        let mut excep = EXCEPINFO::default();
        let r = obj.Invoke(
            id,
            &GUID::zeroed(),
            LOCALE_USER_DEFAULT,
            flags,
            &params,
            if is_put { None } else { Some(&mut result) },
            Some(&mut excep),
            None,
        );
        if debug() {
            eprintln!("call {name} -> {:?}", r.as_ref().map(|_| ()).map_err(|e| e.code()));
        }
        match r {
            Ok(()) => Ok(result),
            Err(e) => {
                // Bila COM melempar exception, ambil kode WIA aslinya
                let code = excep.scode;
                if code != 0 {
                    Err(windows::core::Error::from_hresult(windows::core::HRESULT(code)))
                } else {
                    Err(e)
                }
            }
        }
    }

    unsafe fn get(obj: &IDispatch, name: &str, args: Vec<VARIANT>) -> R<VARIANT> {
        call(obj, name, DISPATCH_FLAGS(DISPATCH_METHOD.0 | DISPATCH_PROPERTYGET.0), args)
    }

    unsafe fn get_obj(obj: &IDispatch, name: &str, args: Vec<VARIANT>) -> R<IDispatch> {
        to_obj(&get(obj, name, args)?)
    }

    /// Ambil objek COM dari VARIANT (VT_DISPATCH atau VT_UNKNOWN).
    unsafe fn to_obj(v: &VARIANT) -> R<IDispatch> {
        let mut u = VARIANT::default();
        VariantChangeType(&mut u, v, VAR_CHANGE_FLAGS(0), VT_UNKNOWN)?;
        IUnknown::try_from(&u)?.cast()
    }

    /// VARIANT bertipe VT_DISPATCH (objek WIA menolak VT_UNKNOWN sebagai argumen).
    unsafe fn dispatch_variant(obj: IDispatch) -> R<VARIANT> {
        let src = VARIANT::from(IUnknown::from(obj));
        let mut dst = VARIANT::default();
        VariantChangeType(&mut dst, &src, VAR_CHANGE_FLAGS(0), VT_DISPATCH)?;
        Ok(dst)
    }

    unsafe fn prop(item: &IDispatch, id: &str) -> R<IDispatch> {
        let props = get_obj(item, "Properties", vec![])?;
        get_obj(&props, "Item", vec![VARIANT::from(id)])
    }

    unsafe fn set_prop(item: &IDispatch, id: &str, v: VARIANT) -> R<()> {
        call(&prop(item, id)?, "Value", DISPATCH_PROPERTYPUT, vec![v]).map(|_| ())
    }

    /// Ubah ImageFile ke PNG bila driver memberi format lain (BMP/TIFF/JPEG).
    unsafe fn to_png(img: IDispatch) -> R<IDispatch> {
        let fmt = BSTR::try_from(&get(&img, "FormatID", vec![])?)?.to_string();
        if fmt.eq_ignore_ascii_case(FORMAT_PNG) {
            return Ok(img);
        }
        let ip = create("WIA.ImageProcess")?;
        let infos = get_obj(&ip, "FilterInfos", vec![])?;
        let convert = get_obj(&infos, "Item", vec![VARIANT::from("Convert")])?;
        let filter_id = get(&convert, "FilterID", vec![])?;
        let filters = get_obj(&ip, "Filters", vec![])?;
        call(&filters, "Add", DISPATCH_METHOD, vec![filter_id])?;
        let filter = get_obj(&filters, "Item", vec![VARIANT::from(1i32)])?;
        let props = get_obj(&filter, "Properties", vec![])?;
        let p = get_obj(&props, "Item", vec![VARIANT::from("FormatID")])?;
        call(&p, "Value", DISPATCH_PROPERTYPUT, vec![VARIANT::from(FORMAT_PNG)])?;
        to_obj(&call(&ip, "Apply", DISPATCH_METHOD, vec![dispatch_variant(img)?])?)
    }

    /// Simpan ImageFile ke `out` (PNG bila bisa; bila tidak, apa adanya —
    /// pembaca gambar mendeteksi format dari isi file).
    unsafe fn save_image(img: IDispatch, out: &Path) -> Result<Option<PathBuf>, String> {
        let _ = std::fs::remove_file(out);
        let img = match to_png(img.clone()) {
            Ok(i) => i,
            Err(_) => img,
        };
        call(&img, "SaveFile", DISPATCH_METHOD, vec![VARIANT::from(BSTR::from(out.display().to_string()))])
            .map_err(|e| format!("Gagal menyimpan hasil scan: {}", get_mg(&e)))?;
        if out.exists() {
            Ok(Some(out.to_path_buf()))
        } else {
            Err("Scanner tidak menghasilkan file".into())
        }
    }

    /// Sambungan ke scanner yang disimpan selama aplikasi terbuka.
    struct Conn {
        device: IDispatch,
        name: String,
    }

    /// Cari scanner WIA pertama lalu sambungkan (bagian yang lambat di driver Epson).
    unsafe fn connect() -> R<Conn> {
        let t = Instant::now();
        let dm = create("WIA.DeviceManager")?;
        let infos = get_obj(&dm, "DeviceInfos", vec![])?;
        let count = i32::try_from(&get(&infos, "Count", vec![])?)?;
        for i in 1..=count {
            let info = get_obj(&infos, "Item", vec![VARIANT::from(i)])?;
            if i32::try_from(&get(&info, "Type", vec![])?).unwrap_or(0) != 1 {
                continue; // bukan scanner
            }
            let name = prop(&info, "Name")
                .and_then(|p| get(&p, "Value", vec![]))
                .and_then(|v| BSTR::try_from(&v))
                .map(|b| b.to_string())
                .unwrap_or_else(|_| "Scanner".into());
            let device = get_obj(&info, "Connect", vec![])?;
            if debug() {
                eprintln!("connect {name}: {:.1}s", t.elapsed().as_secs_f32());
            }
            return Ok(Conn { device, name });
        }
        Err(windows::core::Error::from_hresult(windows::core::HRESULT(WIA_S_NO_DEVICE_AVAILABLE)))
    }

    /// Atur warna, resolusi, dan area scan (seluruh kaca) pada item scanner.
    unsafe fn configure(item: &IDispatch, s: &ScanSettings) {
        // Urutan penting: intent dulu (driver bisa me-reset resolusi), lalu resolusi, lalu area.
        let r = [
            set_prop(item, P_INTENT, VARIANT::from(s.color.intent())),
            set_prop(item, P_XRES, VARIANT::from(s.dpi)),
            set_prop(item, P_YRES, VARIANT::from(s.dpi)),
            set_prop(item, P_XPOS, VARIANT::from(0i32)),
            set_prop(item, P_YPOS, VARIANT::from(0i32)),
        ];
        for id in [P_XEXT, P_YEXT] {
            if let Ok(p) = prop(item, id) {
                if let Ok(max) = get(&p, "SubTypeMax", vec![]) {
                    let _ = call(&p, "Value", DISPATCH_PROPERTYPUT, vec![max]);
                }
            }
        }
        if debug() {
            eprintln!("configure: {:?}", r.iter().map(|x| x.is_ok()).collect::<Vec<_>>());
        }
    }

    /// Scan memakai sambungan yang ada. Ok(None) = dibatalkan pengguna.
    unsafe fn scan_with(conn: &Conn, out: &Path, s: &ScanSettings) -> R<Result<Option<PathBuf>, String>> {
        let item = if s.use_dialog {
            // Dialog driver (pratinjau/pilih area) — memakai perangkat yang sudah tersambung.
            let dlg = create("WIA.CommonDialog")?;
            // ShowSelectItems(Device, Intent, Bias, SingleSelect, UseCommonUI, CancelError)
            let v = call(
                &dlg,
                "ShowSelectItems",
                DISPATCH_METHOD,
                vec![
                    dispatch_variant(conn.device.clone())?,
                    VARIANT::from(s.color.intent()),
                    VARIANT::from(0i32),
                    VARIANT::from(true),
                    VARIANT::from(true),
                    VARIANT::from(false),
                ],
            )?;
            if v.is_empty() {
                return Ok(Ok(None));
            }
            let items = to_obj(&v)?;
            if i32::try_from(&get(&items, "Count", vec![])?).unwrap_or(0) < 1 {
                return Ok(Ok(None));
            }
            get_obj(&items, "Item", vec![VARIANT::from(1i32)])?
        } else {
            let items = get_obj(&conn.device, "Items", vec![])?;
            let item = get_obj(&items, "Item", vec![VARIANT::from(1i32)])?;
            configure(&item, s);
            item
        };
        let t = Instant::now();
        let v = call(&item, "Transfer", DISPATCH_METHOD, vec![VARIANT::from(FORMAT_PNG)])?;
        if debug() {
            eprintln!("transfer: {:.1}s", t.elapsed().as_secs_f32());
        }
        if v.is_empty() {
            return Ok(Ok(None));
        }
        Ok(save_image(to_obj(&v)?, out))
    }

    /// Cadangan: dialog scan Windows lengkap (menyambung sendiri ke scanner).
    unsafe fn acquire_dialog(out: &Path) -> Result<Option<PathBuf>, String> {
        let dlg = create("WIA.CommonDialog").map_err(|e| format!("WIA tidak tersedia: {}", get_mg(&e)))?;
        // ShowAcquireImage(DeviceType=Scanner, Intent, Bias, FormatID, AlwaysSelectDevice, UseCommonUI, CancelError)
        let v = call(
            &dlg,
            "ShowAcquireImage",
            DISPATCH_METHOD,
            vec![
                VARIANT::from(1i32),
                VARIANT::from(0i32),
                VARIANT::from(0i32),
                VARIANT::from(FORMAT_PNG),
                VARIANT::from(false),
                VARIANT::from(true),
                VARIANT::from(false),
            ],
        )
        .map_err(|e| format!("Scanner: {}", get_mg(&e)))?;
        if v.is_empty() {
            return Ok(None);
        }
        match to_obj(&v) {
            Ok(img) => save_image(img, out),
            Err(_) => Ok(None),
        }
    }

    struct State {
        conn: Option<Conn>,
        /// sambung ulang setelah hasil scan dikirim
        reconnect_later: bool,
    }

    impl State {
        unsafe fn connect(&mut self, send: &dyn Fn(Event)) -> bool {
            self.conn = None;
            send(Event::Connecting);
            match connect() {
                Ok(c) => {
                    send(Event::Connected(c.name.clone()));
                    self.conn = Some(c);
                    true
                }
                Err(e) => {
                    send(Event::Offline(get_mg(&e)));
                    false
                }
            }
        }

        unsafe fn scan(&mut self, out: &Path, s: &ScanSettings, send: &dyn Fn(Event)) -> Result<Option<PathBuf>, String> {
            if self.conn.is_none() && !self.connect(send) {
                if s.use_dialog {
                    return acquire_dialog(out);
                }
                return Err("Scanner belum tersambung. Periksa kabel/daya scanner lalu klik \"Sambung ulang\".".into());
            }
            match scan_with(self.conn.as_ref().unwrap(), out, s) {
                Ok(r) => r,
                Err(e) if is_user_error(&e) => Err(format!("Scanner: {}", get_mg(&e))),
                Err(e) if s.use_dialog => {
                    // Driver tidak mendukung dialog pilih-item: pakai dialog scan Windows lengkap,
                    // lalu sambung ulang setelah hasilnya dikirim.
                    if debug() {
                        eprintln!("dialog gagal ({}), pakai ShowAcquireImage", get_mg(&e));
                    }
                    self.conn = None;
                    self.reconnect_later = true;
                    acquire_dialog(out)
                }
                Err(e) => {
                    // Sambungan mungkin putus (scanner dimatikan/tidur): sambung ulang lalu coba sekali lagi.
                    if debug() {
                        eprintln!("scan gagal ({}), sambung ulang", get_mg(&e));
                    }
                    if !self.connect(send) {
                        return Err(format!("Scanner: {}", get_mg(&e)));
                    }
                    match scan_with(self.conn.as_ref().unwrap(), out, s) {
                        Ok(r) => r,
                        Err(e2) => Err(format!("Scanner: {}", get_mg(&e2))),
                    }
                }
            }
        }
    }

    pub fn worker(rx: Receiver<Cmd>, send: &dyn Fn(Event)) {
        unsafe {
            if let Err(e) = CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() {
                send(Event::Offline(format!("COM gagal: {}", e.message())));
                return;
            }
            let _guard = ComGuard;
            let mut st = State { conn: None, reconnect_later: false };
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    Cmd::Connect => {
                        st.connect(send);
                    }
                    Cmd::Scan(out, s) => {
                        let r = st.scan(&out, &s, send);
                        send(Event::ScanDone(r));
                        if std::mem::take(&mut st.reconnect_later) {
                            st.connect(send);
                        }
                    }
                }
            }
        }
    }

    pub fn scan_once(out: &Path, s: ScanSettings) -> Result<Option<PathBuf>, String> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.message())?;
            let _guard = ComGuard;
            let mut st = State { conn: None, reconnect_later: false };
            let log = |e: Event| match e {
                Event::Connecting => eprintln!("menyambung..."),
                Event::Connected(n) => eprintln!("tersambung: {n}"),
                Event::Offline(m) => eprintln!("offline: {m}"),
                Event::ScanDone(_) => {}
            };
            let t = Instant::now();
            st.connect(&log);
            eprintln!("waktu sambung: {:.1}s", t.elapsed().as_secs_f32());
            for n in 1..=2 {
                let t = Instant::now();
                let r = st.scan(out, &s, &log);
                eprintln!("scan {n}: {:.1}s -> {:?}", t.elapsed().as_secs_f32(), r);
                r.clone()?;
            }
            Ok(Some(out.to_path_buf()))
        }
    }

    /// Uji jalur COM tanpa scanner: muat gambar lewat WIA, ubah ke PNG, simpan.
    pub fn convert_file(input: &Path, out: &Path) -> Result<(), String> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.message())?;
            let _guard = ComGuard;
            let img = create("WIA.ImageFile").map_err(|e| get_mg(&e))?;
            call(&img, "LoadFile", DISPATCH_METHOD, vec![VARIANT::from(input.display().to_string().as_str())])
                .map_err(|e| get_mg(&e))?;
            let png = to_png(img).map_err(|e| get_mg(&e))?;
            call(&png, "SaveFile", DISPATCH_METHOD, vec![VARIANT::from(out.display().to_string().as_str())])
                .map_err(|e| get_mg(&e))?;
        }
        Ok(())
    }
}
