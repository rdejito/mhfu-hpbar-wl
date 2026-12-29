// MHFU (vanilla ULUS10391) live monster HP overlay for PPSSPP — native Wayland.
// GTK4 + wlr layer-shell windows that follow PPSSPP's window on Hyprland
// (via `hyprctl`): positioned bottom-left inside it and visible only while
// PPSSPP's workspace is active. Falls back to bottom-left of the monitor
// at x>=1920 when PPSSPP/Hyprland can't be found.
// Reads the fixed monster pointer array at 0x09C12240 (same array the ULUS-10391
// HP Display cheat iterates) via PPSSPP's WebSocket remote debugger, bulk reads
// only: 1 array read + 1 window read per live monster, 1 poll/sec, boss only.
// Struct: species id u16@+0x1A4, cur HP u16@+0x2E4, max HP u16@+0x41E.
// Right-click closes.

use base64::{engine::general_purpose::STANDARD, Engine};
use gtk4::{glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::rc::Rc;
use std::time::Duration;

const PORT: u16 = 45593;
const ARRAY: u32 = 0x09C12240;
const NSLOTS: usize = 12;
const OFF_ID: usize = 0x1A4;
const OFF_CUR: usize = 0x2E4;
const OFF_MAX: usize = 0x41E;
const OFF_TMPL: usize = 0x4C8; // per-family template pointer (stable across quests)
const W: f64 = 280.0;
const H: f64 = 64.0;

// ---------- settings (persisted to ~/.config/mhfu-hpbar/config.txt) ----------
#[derive(Clone, Copy)]
struct Cfg { poll_secs: u32, show_small: bool }
const DEFAULT_CFG: Cfg = Cfg { poll_secs: 1, show_small: true };

fn cfg_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config/mhfu-hpbar/config.txt"))
}
fn load_cfg() -> Cfg {
    let mut c = DEFAULT_CFG;
    if let Some(p) = cfg_path() {
        if let Ok(txt) = std::fs::read_to_string(&p) {
            for line in txt.lines() {
                let Some((k, v)) = line.split_once('=') else { continue };
                match (k.trim(), v.trim()) {
                    ("poll_secs", v) => if let Ok(n) = v.parse::<u32>() { c.poll_secs = n.clamp(1, 5); },
                    ("show_small", v) => c.show_small = v == "true",
                    _ => {}
                }
            }
        }
    }
    c
}
fn save_cfg(c: &Cfg) {
    if let Some(p) = cfg_path() {
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(&p, format!("poll_secs={}\nshow_small={}\n", c.poll_secs, c.show_small));
    }
}

// ---------- PPSSPP window tracking (Hyprland via hyprctl) ----------
#[derive(Clone, Debug, PartialEq)]
struct WinInfo {
    at: (i32, i32), size: (i32, i32),    // PPSSPP window rect (global coords)
    mon_at: (i32, i32), mon_size: (i32, i32), // its monitor rect
    visible: bool,                       // PPSSPP's workspace is active on that monitor
}

fn json_ints_after(s: &str, key: &str, from: usize) -> Option<(i32, i32)> {
    // First two integers after `key` up to the closing ']' (e.g. `"at": [1923, 39]`).
    let i = s[from..].find(key)? + from + key.len();
    let end = s[i..].find(']')? + i;
    let seg = &s[i..end];
    let mut nums = seg.split(|c: char| !(c.is_ascii_digit() || c == '-')).filter(|t| !t.is_empty());
    let a: i32 = nums.next()?.parse().ok()?;
    let b: i32 = nums.next()?.parse().ok()?;
    Some((a, b))
}
fn json_int_after(s: &str, key: &str, from: usize) -> Option<i32> {
    let i = s[from..].find(key)? + from + key.len();
    s[i..].trim_start_matches([' ', ':', '[']).split(|c: char| !c.is_ascii_digit() && c != '-').next()?.trim().parse().ok()
}

/// Locate PPSSPP among `hyprctl clients -j`; None if not running (or not Hyprland).
fn track_ppsspp() -> Option<WinInfo> {
    let out = std::process::Command::new("hyprctl").args(["clients", "-j"]).output().ok()?;
    if !out.status.success() { return None; }
    let s = String::from_utf8_lossy(&out.stdout);
    let ci = s.find("\"PPSSPP")?;
    // Window rect/workspace/monitor appear BEFORE "class" in hyprctl's JSON,
    // so search backwards from the class key to this client object's start
    // (a plain rfind('{') / rfind("address") would hit the nested
    // "workspace" object instead; client objects start at 4-space indent).
    let obj_start = s[..ci].rfind("{\n    \"address\": \"0x").unwrap_or(0);
    let at = json_ints_after(&s, "\"at\":", obj_start)?;
    let size = json_ints_after(&s, "\"size\":", obj_start)?;
    let ws_id = { let w = obj_start + s[obj_start..ci].rfind("\"workspace\":")?; json_int_after(&s, "\"id\":", w)? };
    let mon_id = { let w = obj_start + s[obj_start..ci].rfind("\"monitor\":")?; json_int_after(&s, "\"monitor\":", w)? };
    // Active workspace per monitor -> whether PPSSPP's workspace is shown.
    let mout = std::process::Command::new("hyprctl").args(["monitors", "-j"]).output().ok()?;
    let ms = String::from_utf8_lossy(&mout.stdout);
    let mut mon_at = (0, 0); let mut mon_size = (0, 0); let mut visible = false;
    for chunk in ms.split("},{\n") {
        if json_int_after(chunk, "\"id\":", 0) != Some(mon_id) { continue; }
        mon_at = json_ints_after(chunk, "\"x\":", 0).unwrap_or((0, 0));
        mon_size = (json_int_after(chunk, "\"width\":", 0).unwrap_or(0), json_int_after(chunk, "\"height\":", 0).unwrap_or(0));
        visible = chunk.contains("\"activeWorkspace\"") && json_int_after(chunk, "\"id\":", chunk.find("\"activeWorkspace\"")?) == Some(ws_id);
        break;
    }
    if mon_size.0 == 0 { return None; }
    Some(WinInfo { at, size, mon_at, mon_size, visible })
}

fn name_for(tmpl: u32, id: u16, max: u16, f40c: u16, f450: u16) -> String {
    // Prefer template pointer (+0x4C8): it distinguishes families that share +0x1A4.
    match tmpl {
        0x09BFAB40 => "Bulldrome".into(),
        0x09BF1940 if max < 400 => "Conga".into(),
        0x09BF1940 => "Congalala".into(),
        0x09BEF380 if max >= 400 => "Blangonga".into(),
        0x09BEF380 => "Blango".into(),
        0x09BDB6B0 if max >= 300 => "Velocidrome".into(),
        0x09BDB6B0 => "Genprey".into(), // live-corrected: desert specimens (id32, 80HP) are Genprey; same tmpl is Giaprey in snow / Velociprey elsewhere (area-dependent)
        0x09BE3150 if max >= 300 => "Velocidrome".into(), // verified live: 839 HP specimen
        0x09BE3150 => "Velociprey".into(),
        0x09BDC370 => "Vespoid".into(), // live-corrected: 32 HP winged specimen in-area is Vespoid, not Hornetaur (HP threshold was cross-quest noise)
        0x09D2CA30 => "Khezu".into(),
        0x09D387F0 => "Yian Kut-Ku".into(), // live: Training School Yian Kut-Ku, id 48, 560 HP (was mislabeled Khezu via id fallback)
        0x09BD6F88 => "Cephalos".into(), // live: desert pair, id 48, 240 HP — shares id 48 with Yian Kut-Ku, NOT a boss. Boss variant Cephadrome has a distinct (unmapped) template.
        0x09BE4180 => "Giadrome".into(), // verified live: id 32, 839 HP specimen
        0x09BD9BF8 if f40c == 20 && f450 == 200 => "Apceros".into(), // desert specimens (verified vs Jungle Aptonoth: +0x40c=30/+0x450=50)
        0x09BD9BF8 => "Aptonoth".into(),
        0x09BE6D10 => "Ice Block".into(),
        0x09BD53D8 if max < 80 => "Mosswine".into(),
        0x09BD53D8 => "Bullfango".into(),
        0x09BD4598 => "Kelbi".into(), // live-corrected: 48 HP specimens in-area are Kelbi, not Anteka (snow-area variant shares this template)
        _ => match id {
            // Fallback by family id (+0x1A4) for unmapped templates.
            2 => "Ice Block".into(),
            19 if max >= 400 => "Bulldrome".into(),
            19 if max < 80 => "Mosswine".into(),
            19 => "Bullfango".into(),
            34 if max < 400 => "Conga".into(),
            34 => "Congalala".into(),
            24 => "Vespoid".into(),
            16 => "Felyne Forager".into(),
            23 => "Pointed Ears NPC".into(),
            42 => "Hermitaur".into(),
            // No id-48 fallback: id 48 is shared (verified Yian Kut-Ku tmpl 0x09D387F0 vs other tmpl 0x09BD6F88 specimens that are not Kut-Ku/bosses).
            28 if f40c == 20 && f450 == 200 => "Apceros".into(),
            28 => "Aptonoth".into(),
            26 => "Kelbi".into(),
            _ => format!("Monster #{id}"),
        },
    }
}

// ---------- minimal WebSocket client (PPSSPP remote debugger) ----------
struct Ws { s: TcpStream, tick: u32 }
impl Ws {
    fn connect() -> Option<Ws> {
        let mut s = TcpStream::connect(("127.0.0.1", PORT)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
        let key = STANDARD.encode([7u8; 16]);
        s.write_all(format!("GET /debugger HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).ok()?;
        let mut buf = vec![0u8; 4096];
        let n = s.read(&mut buf).ok()?;
        if !String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 101") { return None; }
        Some(Ws { s, tick: 0 })
    }
    fn send(&mut self, txt: &str) -> std::io::Result<()> {
        let p = txt.as_bytes();
        let mask = [1u8, 2, 3, 4];
        let mut hdr = vec![0x81u8];
        if p.len() < 126 { hdr.push(0x80 | p.len() as u8); }
        else if p.len() < 65536 { hdr.push(0x80 | 126); hdr.extend_from_slice(&(p.len() as u16).to_be_bytes()); }
        else { hdr.push(0x80 | 127); hdr.extend_from_slice(&(p.len() as u64).to_be_bytes()); }
        hdr.extend_from_slice(&mask);
        self.s.write_all(&hdr)?;
        let masked: Vec<u8> = p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]).collect();
        self.s.write_all(&masked)
    }
    fn recv(&mut self) -> Option<String> {
        let mut payload = Vec::new();
        loop {
            let mut h = [0u8; 2];
            self.s.read_exact(&mut h).ok()?;
            let fin = h[0] & 0x80 != 0;
            let mut len = (h[1] & 0x7f) as u64;
            if len == 126 { let mut b = [0u8; 2]; self.s.read_exact(&mut b).ok()?; len = u16::from_be_bytes(b) as u64; }
            else if len == 127 { let mut b = [0u8; 8]; self.s.read_exact(&mut b).ok()?; len = u64::from_be_bytes(b); }
            if h[1] & 0x80 != 0 { let mut m = [0u8; 4]; self.s.read_exact(&mut m).ok()?; }
            let mut chunk = vec![0u8; len as usize];
            self.s.read_exact(&mut chunk).ok()?;
            payload.extend_from_slice(&chunk);
            if fin { break; }
        }
        String::from_utf8(payload).ok()
    }
    fn read_mem(&mut self, addr: u32, size: u32) -> Option<Vec<u8>> {
        self.tick += 1;
        let t = format!("t{}", self.tick);
        self.send(&format!("{{\"event\":\"memory.read\",\"address\":{addr},\"size\":{size},\"ticket\":\"{t}\"}}")).ok()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let m = self.recv()?;
            if m.contains(&format!("\"ticket\":\"{t}\"")) {
                if m.contains("\"event\":\"error\"") { return None; }
                let i = m.find("\"base64\":\"")? + 10;
                let j = m[i..].find('"')? + i;
                return STANDARD.decode(&m[i..j]).ok();
            }
        }
        None
    }
    fn u16_at(&mut self, a: u32) -> Option<u16> {
        Some(u16::from_le_bytes(self.read_mem(a, 2)?.try_into().ok()?))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Monster { name: String, cur: u16, max: u16 }

fn poll(ws: &mut Option<Ws>) -> Option<Vec<Monster>> {
    if ws.is_none() { *ws = Ws::connect(); }
    let w = ws.as_mut()?;
    let raw = w.read_mem(ARRAY, 4 * NSLOTS as u32)?;
    let mut mons: Vec<Monster> = Vec::new();
    for k in 0..NSLOTS {
        let st = u32::from_le_bytes(raw[4*k..4*k+4].try_into().ok()?);
        if !(0x0880_0000..0x0A00_0000).contains(&st) { continue; }
        // One block covers +0x1A4 (id) .. +0x4CC (template ptr), including cur/max.
        let win = match w.read_mem(st + OFF_ID as u32, (OFF_TMPL - OFF_ID + 4) as u32) {
            Some(v) => v, None => continue,
        };
        if win.len() < OFF_TMPL - OFF_ID + 4 { continue; }
        let id = u16::from_le_bytes(win[0..2].try_into().unwrap());
        let cur = u16::from_le_bytes(win[OFF_CUR - OFF_ID..OFF_CUR - OFF_ID + 2].try_into().unwrap());
        let max = u16::from_le_bytes(win[OFF_MAX - OFF_ID..OFF_MAX - OFF_ID + 2].try_into().unwrap());
        let tmpl = u32::from_le_bytes(win[OFF_TMPL - OFF_ID..OFF_TMPL - OFF_ID + 4].try_into().unwrap());
        let f40c = u16::from_le_bytes(win[0x40C - OFF_ID..0x40C - OFF_ID + 2].try_into().unwrap());
        let f450 = u16::from_le_bytes(win[0x450 - OFF_ID..0x450 - OFF_ID + 2].try_into().unwrap());
        if max == 0 || max > 60000 || cur > max { continue; }
        // Skip non-monster environmental objects.
        if tmpl == 0x09BE6D10 { continue; }
        mons.push(Monster { name: name_for(tmpl, id, max, f40c, f450), cur, max });
    }
    mons.sort_by_key(|m| std::cmp::Reverse(m.max));
    Some(mons)
}

// Large monsters identified by name (incl. Giadrome/Velocidrome semi-bosses,
/// which can be <400 HP in village quests per FAQ 79232). Known small mobs
/// are never bosses regardless of HP — at high rank common-mob HP can pass
/// 400, so HP alone must not decide boss-ness for named monsters.
const LARGE_NAMES: &[&str] = &["Bulldrome", "Congalala", "Blangonga", "Velocidrome", "Giadrome", "Khezu", "Yian Kut-Ku"];

fn is_boss(m: &Monster) -> bool {
    LARGE_NAMES.contains(&m.name.as_str())
        // Last resort for still-unmapped species only: large HP ~= large monster.
        || (m.name.starts_with("Monster #") && m.max >= 400)
}

fn boss(mons: &[Monster]) -> Option<&Monster> {
    mons.iter().find(|m| is_boss(m))
}

fn small_mobs(mons: &[Monster]) -> Vec<&Monster> {
    mons.iter().filter(|m| !is_boss(m) && m.cur > 0).collect()
}

fn draw(cr: &gtk4::cairo::Context, mons: &[Monster]) {
    cr.set_operator(gtk4::cairo::Operator::Source);
    cr.set_source_rgba(0.05, 0.05, 0.06, 0.82);
    cr.paint().ok();
    cr.set_operator(gtk4::cairo::Operator::Over);
    let (mut frac, mut col, mut text) = (0.0f64, (0.88, 0.32, 0.32), "waiting for PPSSPP / no boss".to_string());
    if let Some(m) = boss(mons) {
        frac = m.cur as f64 / m.max as f64;
        col = if frac > 0.5 { (0.88, 0.32, 0.32) } else if frac > 0.25 { (0.88, 0.66, 0.32) } else { (0.32, 0.78, 0.47) };
        let cap = if m.cur > 0 && frac <= 0.25 { "  CAPTURE" } else { "" };
        text = format!("{} · {:.0}%{}   {}/{}", m.name, frac * 100.0, cap, m.cur, m.max);
    }
    // bar background + fill
    cr.set_source_rgb(0.13, 0.13, 0.15);
    cr.rectangle(10.0, 10.0, W - 20.0, 18.0); cr.fill().ok();
    cr.set_source_rgb(col.0, col.1, col.2);
    cr.rectangle(10.0, 10.0, (W - 20.0) * frac, 18.0); cr.fill().ok();
    // text, auto-shrunk to always fit inside the window
    cr.set_source_rgb(0.95, 0.95, 0.95);
    cr.select_font_face("JetBrains Mono", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Bold);
    let mut size = 13.0f64;
    loop {
        cr.set_font_size(size);
        let w = cr.text_extents(&text).map(|e| e.x_advance()).unwrap_or(0.0);
        if w <= W - 20.0 || size <= 8.0 { break; }
        size -= 0.5;
    }
    cr.move_to(10.0, 50.0);
    cr.show_text(&text).ok();
}

fn draw_small(cr: &gtk4::cairo::Context, mons: &[Monster]) {
    cr.set_operator(gtk4::cairo::Operator::Source);
    cr.set_source_rgba(0.05, 0.05, 0.06, 0.82);
    cr.paint().ok();
    cr.set_operator(gtk4::cairo::Operator::Over);
    cr.set_source_rgb(0.95, 0.95, 0.95);
    cr.select_font_face("JetBrains Mono", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Bold);
    let small = small_mobs(mons);
    if small.is_empty() {
        cr.set_font_size(11.0);
        cr.move_to(10.0, 24.0);
        cr.show_text("no small monsters").ok();
        return;
    }
    for (i, m) in small.iter().take(6).enumerate() {
        let y = 12.0 + i as f64 * 32.0;
        let frac = m.cur as f64 / m.max as f64;
        cr.set_source_rgb(0.13, 0.13, 0.15);
        cr.rectangle(10.0, y, W - 20.0, 10.0); cr.fill().ok();
        cr.set_source_rgb(0.48, 0.56, 0.69);
        cr.rectangle(10.0, y, (W - 20.0) * frac, 10.0); cr.fill().ok();
        let text = format!("{}  {}/{}", m.name, m.cur, m.max);
        cr.set_source_rgb(0.95, 0.95, 0.95);
        let mut size = 11.0f64;
        loop {
            cr.set_font_size(size);
            let w = cr.text_extents(&text).map(|e| e.x_advance()).unwrap_or(0.0);
            if w <= W - 20.0 || size <= 8.0 { break; }
            size -= 0.5;
        }
        cr.move_to(10.0, y + 24.0);
        cr.show_text(&text).ok();
    }
}

fn main() {
    let start_settings = std::env::args().any(|a| a == "--settings");
    let app = gtk4::Application::builder()
        .application_id("dev.mhfu.hpbar")
        .build();

    app.connect_activate(move |app| {
        // Make window background transparent so Cairo alpha shows through.
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(".hpbar-overlay { background-color: transparent; background-image: none; }");
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("hpbar-overlay");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_anchor(Edge::Bottom, true);
        window.set_anchor(Edge::Left, true);
        window.set_margin(Edge::Bottom, 16);
        window.set_margin(Edge::Left, 24);

        // Put it on the monitor at x>=1920 (PPSSPP's monitor), if found.
        if let Some(disp) = gtk4::gdk::Display::default() {
            for i in 0..disp.monitors().n_items() {
                if let Some(mon) = disp.monitors().item(i).and_then(|o| o.downcast::<gtk4::gdk::Monitor>().ok()) {
                    if mon.geometry().x() >= 1920 {
                        window.set_monitor(Some(&mon));
                        break;
                    }
                }
            }
        }

        let cfg0 = load_cfg();
        let poll_secs = Rc::new(Cell::new(cfg0.poll_secs));
        let show_small = Rc::new(Cell::new(cfg0.show_small));
        let poll_atomic = Arc::new(AtomicU32::new(cfg0.poll_secs));
        let reconnect_flag = Arc::new(AtomicBool::new(false));
        let status_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

        let state: Rc<RefCell<Vec<Monster>>> = Rc::new(RefCell::new(Vec::new()));
        let area = gtk4::DrawingArea::new();
        area.set_content_width(W as i32);
        area.set_content_height(H as i32);
        let st = state.clone();
        area.set_draw_func(move |_, cr, _, _| draw(cr, &st.borrow()));
        window.set_child(Some(&area));

        // second window: small monsters, below the boss bar
        let window2 = gtk4::ApplicationWindow::new(app);
        window2.add_css_class("hpbar-overlay");
        window2.init_layer_shell();
        window2.set_layer(Layer::Overlay);
        window2.set_keyboard_mode(KeyboardMode::None);
        window2.set_anchor(Edge::Bottom, true);
        window2.set_anchor(Edge::Left, true);
        window2.set_margin(Edge::Bottom, 16 + H as i32 + 8);
        window2.set_margin(Edge::Left, 24);
        if let Some(disp) = gtk4::gdk::Display::default() {
            for i in 0..disp.monitors().n_items() {
                if let Some(mon) = disp.monitors().item(i).and_then(|o| o.downcast::<gtk4::gdk::Monitor>().ok()) {
                    if mon.geometry().x() >= 1920 {
                        window2.set_monitor(Some(&mon));
                        break;
                    }
                }
            }
        }
        let area_s = gtk4::DrawingArea::new();
        area_s.set_content_width(W as i32);
        area_s.set_content_height(200);
        let st2 = state.clone();
        area_s.set_draw_func(move |_, cr, _, _| draw_small(cr, &st2.borrow()));
        window2.set_child(Some(&area_s));


        // ---------- settings window (normal window; right-click overlay or --settings) ----------
        let settings = gtk4::ApplicationWindow::new(app);
        settings.set_title(Some("MHFU HP Bar — Settings"));
        settings.set_default_size(380, 260);
        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        vbox.set_margin_top(16); vbox.set_margin_bottom(16);
        vbox.set_margin_start(16); vbox.set_margin_end(16);
        let status_label = gtk4::Label::new(Some("PPSSPP: …"));
        status_label.set_xalign(0.0);
        vbox.append(&status_label);

        let save = |poll_secs: &Rc<Cell<u32>>, show_small: &Rc<Cell<bool>>| {
            save_cfg(&Cfg { poll_secs: poll_secs.get(), show_small: show_small.get() });
        };
        vbox.append(&gtk4::Label::new(Some("Poll interval (seconds):")));
        let poll_adj = gtk4::Adjustment::new(poll_secs.get() as f64, 1.0, 5.0, 1.0, 1.0, 0.0);
        let poll_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&poll_adj));
        poll_scale.set_draw_value(true);
        {
            let poll_secs_c = poll_secs.clone(); let ss_c = show_small.clone(); let pa_c = poll_atomic.clone();
            poll_scale.connect_value_changed(move |sc| {
                let v = sc.value().round() as u32;
                poll_secs_c.set(v);
                pa_c.store(v, Ordering::SeqCst);
                save(&poll_secs_c, &ss_c);
            });
        }
        vbox.append(&poll_scale);


        let small_check = gtk4::CheckButton::with_label("Show small-monster window");
        small_check.set_active(show_small.get());
        {
            let poll_secs_c = poll_secs.clone(); let ss_c = show_small.clone();
            let w2 = window2.clone();
            small_check.connect_toggled(move |cb| {
                let on = cb.is_active();
                ss_c.set(on);
                w2.set_visible(on);
                save(&poll_secs_c, &ss_c);
            });
        }
        vbox.append(&small_check);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let reconnect_btn = gtk4::Button::with_label("Reconnect now");
        {
            let rf_c = reconnect_flag.clone();
            reconnect_btn.connect_clicked(move |_| rf_c.store(true, Ordering::SeqCst));
        }
        let quit_btn = gtk4::Button::with_label("Quit");
        {
            let app_c = app.clone();
            quit_btn.connect_clicked(move |_| app_c.quit());
        }
        btn_row.append(&reconnect_btn);
        btn_row.append(&quit_btn);
        vbox.append(&btn_row);
        vbox.append(&gtk4::Label::new(Some("Right-click the overlay to open this window.")));
        settings.set_child(Some(&vbox));

        // right-click either overlay window -> open settings (Quit is in there)
        for w in [&window, &window2] {
            let click = gtk4::GestureClick::new();
            click.set_button(3);
            let settings_c = settings.clone();
            click.connect_released(move |_, _, _, _| settings_c.present());
            w.add_controller(click);
        }

        window.present();
        if show_small.get() { window2.present(); }
        if start_settings { settings.present(); }

        // Poll PPSSPP on a background thread so a wedged debugger read can
        // never freeze the GTK main thread (window "not responding").
        let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<Monster>>>();
        {
            let poll_atomic_t = poll_atomic.clone();
            let reconnect_t = reconnect_flag.clone();
            std::thread::spawn(move || {
                let mut ws: Option<Ws> = None;
                let mut backoff: u32 = 0;
                loop {
                    if reconnect_t.swap(false, Ordering::SeqCst) { ws = None; backoff = 0; }
                    // PPSSPP's debugger leaks a handler thread per abruptly-closed
                    // connection, so never reconnect-storm: wait between retries.
                    if backoff > 0 {
                        backoff -= 1;
                        if tx.send(None).is_err() { break; }
                    } else {
                        let m = poll(&mut ws);
                        if m.is_none() { ws = None; backoff = 9; }
                        if tx.send(m).is_err() { break; }
                    }
                    let secs = poll_atomic_t.load(Ordering::SeqCst).max(1) as u64;
                    std::thread::sleep(Duration::from_secs(secs));
                }
            });
        }
        // Track PPSSPP's window on a background thread (hyprctl each 250ms):
        // keep the bars bottom-left inside it and hide them on other workspaces.
        let (gtx, grx) = std::sync::mpsc::channel::<Option<WinInfo>>();
        std::thread::spawn(move || loop {
            if gtx.send(track_ppsspp()).is_err() { break; }
            std::thread::sleep(Duration::from_millis(250));
        });
        let mut last_geom: Option<Option<WinInfo>> = None;
        let win_c = window.clone(); let win2_c = window2.clone();
        let show_small_c = show_small.clone();
        let status_t = status_text.clone();
        let status_label_t = status_label.clone();
        glib::timeout_add_local(Duration::from_millis(250), move || {
            // --- follow PPSSPP's window ---
            let mut geom: Option<Option<WinInfo>> = None;
            while let Ok(g) = grx.try_recv() { geom = Some(g); }
            if let Some(cur_opt) = geom {
                if last_geom.as_ref() != Some(&cur_opt) {
                    last_geom = Some(cur_opt.clone());
                    match cur_opt {
                        Some(cur) if cur.visible => {
                            // Follow PPSSPP across monitors (e.g. to the laptop
                            // screen): layer-shell windows stay on the monitor
                            // they were mapped with unless we move them.
                            if let Some(disp) = gtk4::gdk::Display::default() {
                                for i in 0..disp.monitors().n_items() {
                                    if let Some(mon) = disp.monitors().item(i).and_then(|o| o.downcast::<gtk4::gdk::Monitor>().ok()) {
                                        let g = mon.geometry();
                                        if g.x() == cur.mon_at.0 && g.y() == cur.mon_at.1 {
                                            win_c.set_monitor(Some(&mon));
                                            win2_c.set_monitor(Some(&mon));
                                            break;
                                        }
                                    }
                                }
                            }
                            let left = (cur.at.0 - cur.mon_at.0 + 24).max(0);
                            let mon_bottom = cur.mon_at.1 + cur.mon_size.1;
                            let win_bottom = cur.at.1 + cur.size.1;
                            let bottom = (mon_bottom - (win_bottom - 16)).max(0);
                            let small_bottom = bottom + H as i32 + 8;
                            win_c.set_margin(Edge::Left, left);
                            win_c.set_margin(Edge::Bottom, bottom);
                            win2_c.set_margin(Edge::Left, left);
                            win2_c.set_margin(Edge::Bottom, small_bottom);
                            win_c.set_visible(true);
                            if show_small_c.get() { win2_c.set_visible(true); }
                        }
                        Some(_) => { // PPSSPP exists but its workspace is inactive
                            win_c.set_visible(false);
                            win2_c.set_visible(false);
                        }
                        None => { // no PPSSPP/Hyprland: fallback placement, always shown
                            win_c.set_margin(Edge::Left, 24);
                            win_c.set_margin(Edge::Bottom, 16);
                            win2_c.set_margin(Edge::Left, 24);
                            win2_c.set_margin(Edge::Bottom, 16 + H as i32 + 8);
                            win_c.set_visible(true);
                            if show_small_c.get() { win2_c.set_visible(true); }
                        }
                    }
                }
            }
            let mut latest: Option<Option<Vec<Monster>>> = None;
            while let Ok(msg) = rx.try_recv() { latest = Some(msg); }
            if let Some(msg) = latest {
                let connected = msg.is_some();
                let txt = if connected { "PPSSPP: connected" } else { "PPSSPP: not found (retrying)" };
                if *status_t.borrow() != txt {
                    *status_t.borrow_mut() = txt.to_string();
                    status_label_t.set_text(txt);
                }
                let m = msg.unwrap_or_default();
                if *state.borrow() != m {
                    *state.borrow_mut() = m;
                    area.queue_draw();
                    area_s.queue_draw();
                }
            }
            glib::ControlFlow::Continue
        });
    });

    let _ = app.run_with_args(&[] as &[&str]);
}
