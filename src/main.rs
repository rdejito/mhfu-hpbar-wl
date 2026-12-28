// MHFU (vanilla ULUS10391) live monster HP overlay for PPSSPP — native Wayland.
// GTK4 + wlr layer-shell window anchored top-right on PPSSPP's monitor.
// Reads the fixed monster pointer array at 0x09C12240 (same array the ULUS-10391
// HP Display cheat iterates) via PPSSPP's WebSocket remote debugger, bulk reads
// only: 1 array read + 1 window read per live monster, 1 poll/sec, boss only.
// Struct: species id u16@+0x1A4, cur HP u16@+0x2E4, max HP u16@+0x41E.
// Right-click closes.

use base64::{engine::general_purpose::STANDARD, Engine};
use gtk4::{glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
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
struct Cfg { poll_secs: u32, threshold: u16, show_small: bool }
const DEFAULT_CFG: Cfg = Cfg { poll_secs: 1, threshold: 400, show_small: true };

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
                    ("threshold", v) => if let Ok(n) = v.parse::<u16>() { c.threshold = n.clamp(200, 1000); },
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
        let _ = std::fs::write(&p, format!("poll_secs={}\nthreshold={}\nshow_small={}\n", c.poll_secs, c.threshold, c.show_small));
    }
}

fn name_for(tmpl: u32, id: u16, max: u16) -> String {
    // Prefer template pointer (+0x4C8): it distinguishes families that share +0x1A4.
    match tmpl {
        0x09BFAB40 => "Bulldrome".into(),
        0x09BF1940 if max < 400 => "Conga".into(),
        0x09BF1940 => "Congalala".into(),
        0x09BEF380 if max >= 400 => "Blangonga".into(),
        0x09BEF380 => "Blango".into(),
        0x09BDB6B0 if max >= 300 => "Velocidrome".into(),
        0x09BDB6B0 => "Velociprey".into(), // live: same tmpl/id/HP is Giaprey in snow areas; Velociprey elsewhere (area-dependent)
        0x09BE3150 if max >= 300 => "Velocidrome".into(), // verified live: 839 HP specimen
        0x09BE3150 => "Velociprey".into(),
        0x09BDC370 if max < 100 => "Hornetaur".into(), // verified live: ground specimens at 40-50 HP
        0x09BDC370 => "Vespoid".into(), // flying specimens at 100 HP
        0x09D2CA30 => "Khezu".into(),
        0x09BE4180 => "Giadrome".into(), // verified live: id 32, 839 HP specimen
        0x09BD9BF8 => "Aptonoth".into(), // verified live: id 28, 88-121 HP herbivores, not Popo
        0x09BE6D10 => "Ice Block".into(),
        0x09BD53D8 if max < 80 => "Mosswine".into(),
        0x09BD53D8 => "Bullfango".into(),
        0x09BD4598 => "Anteka".into(), // verified live: 27 HP specimens are Anteka, not Kelbi
        _ => match id {
            // Fallback by family id (+0x1A4) for unmapped templates.
            2 => "Ice Block".into(),
            19 if max >= 400 => "Bulldrome".into(),
            19 if max < 80 => "Mosswine".into(),
            19 => "Bullfango".into(),
            34 if max < 400 => "Conga".into(),
            34 => "Congalala".into(),
            24 if max < 100 => "Hornetaur".into(),
            24 => "Vespoid".into(),
            16 => "Felyne Forager".into(),
            23 => "Pointed Ears NPC".into(),
            42 => "Hermitaur".into(),
            48 => "Khezu".into(),
            28 => "Aptonoth".into(),
            26 => "Anteka".into(),
            _ => format!("Monster #{id}"),
        },
    }
}

// ---------- minimal WebSocket client (PPSSPP remote debugger) ----------
struct Ws { s: TcpStream, tick: u32 }
impl Ws {
    fn connect() -> Option<Ws> {
        let mut s = TcpStream::connect(("127.0.0.1", PORT)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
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
        for _ in 0..50 {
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
        if max == 0 || max > 60000 || cur > max { continue; }
        // Skip non-monster environmental objects.
        if tmpl == 0x09BE6D10 { continue; }
        mons.push(Monster { name: name_for(tmpl, id, max), cur, max });
    }
    mons.sort_by_key(|m| std::cmp::Reverse(m.max));
    Some(mons)
}

fn is_boss(m: &Monster, threshold: u16) -> bool {
    // Boss = large monster (max HP >= threshold), plus Giadrome/Velocidrome as
    // semi-bosses: per FAQ 79232 they can have <400 max HP (Giadrome 320,
    // Velocidrome 360 in village quests) but still count as bosses.
    m.max >= threshold || m.name == "Giadrome" || m.name == "Velocidrome"
}

fn boss<'a>(mons: &'a [Monster], threshold: u16) -> Option<&'a Monster> {
    mons.iter().find(|m| is_boss(m, threshold))
}

fn small_mobs<'a>(mons: &'a [Monster], threshold: u16) -> Vec<&'a Monster> {
    mons.iter().filter(|m| !is_boss(m, threshold) && m.cur > 0).collect()
}

fn draw(cr: &gtk4::cairo::Context, mons: &[Monster], threshold: u16) {
    cr.set_operator(gtk4::cairo::Operator::Source);
    cr.set_source_rgba(0.05, 0.05, 0.06, 0.82);
    cr.paint().ok();
    cr.set_operator(gtk4::cairo::Operator::Over);
    let (mut frac, mut col, mut text) = (0.0f64, (0.88, 0.32, 0.32), "waiting for PPSSPP / no boss".to_string());
    if let Some(m) = boss(mons, threshold) {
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

fn draw_small(cr: &gtk4::cairo::Context, mons: &[Monster], threshold: u16) {
    cr.set_operator(gtk4::cairo::Operator::Source);
    cr.set_source_rgba(0.05, 0.05, 0.06, 0.82);
    cr.paint().ok();
    cr.set_operator(gtk4::cairo::Operator::Over);
    cr.set_source_rgb(0.95, 0.95, 0.95);
    cr.select_font_face("JetBrains Mono", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Bold);
    let small = small_mobs(mons, threshold);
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
        let threshold = Rc::new(Cell::new(cfg0.threshold));
        let show_small = Rc::new(Cell::new(cfg0.show_small));
        let ws_shared: Rc<RefCell<Option<Ws>>> = Rc::new(RefCell::new(None));
        let backoff_shared: Rc<Cell<u32>> = Rc::new(Cell::new(0));
        let status_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

        let state: Rc<RefCell<Vec<Monster>>> = Rc::new(RefCell::new(Vec::new()));
        let area = gtk4::DrawingArea::new();
        area.set_content_width(W as i32);
        area.set_content_height(H as i32);
        let st = state.clone();
        let th = threshold.clone();
        area.set_draw_func(move |_, cr, _, _| draw(cr, &st.borrow(), th.get()));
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
        let th2 = threshold.clone();
        area_s.set_draw_func(move |_, cr, _, _| draw_small(cr, &st2.borrow(), th2.get()));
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

        let save = |poll_secs: &Rc<Cell<u32>>, threshold: &Rc<Cell<u16>>, show_small: &Rc<Cell<bool>>| {
            save_cfg(&Cfg { poll_secs: poll_secs.get(), threshold: threshold.get(), show_small: show_small.get() });
        };
        vbox.append(&gtk4::Label::new(Some("Poll interval (seconds):")));
        let poll_adj = gtk4::Adjustment::new(poll_secs.get() as f64, 1.0, 5.0, 1.0, 1.0, 0.0);
        let poll_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&poll_adj));
        poll_scale.set_draw_value(true);
        {
            let poll_secs_c = poll_secs.clone(); let th_c = threshold.clone(); let ss_c = show_small.clone();
            poll_scale.connect_value_changed(move |sc| {
                poll_secs_c.set(sc.value().round() as u32);
                save(&poll_secs_c, &th_c, &ss_c);
            });
        }
        vbox.append(&poll_scale);

        vbox.append(&gtk4::Label::new(Some("Boss threshold (max HP ≥):")));
        let th_adj = gtk4::Adjustment::new(threshold.get() as f64, 200.0, 1000.0, 50.0, 50.0, 0.0);
        let th_spin = gtk4::SpinButton::new(Some(&th_adj), 50.0, 0);
        {
            let poll_secs_c = poll_secs.clone(); let th_c = threshold.clone(); let ss_c = show_small.clone();
            th_spin.connect_value_changed(move |sb| {
                th_c.set(sb.value() as u16);
                save(&poll_secs_c, &th_c, &ss_c);
            });
        }
        vbox.append(&th_spin);

        let small_check = gtk4::CheckButton::with_label("Show small-monster window");
        small_check.set_active(show_small.get());
        {
            let poll_secs_c = poll_secs.clone(); let th_c = threshold.clone(); let ss_c = show_small.clone();
            let w2 = window2.clone();
            small_check.connect_toggled(move |cb| {
                let on = cb.is_active();
                ss_c.set(on);
                w2.set_visible(on);
                save(&poll_secs_c, &th_c, &ss_c);
            });
        }
        vbox.append(&small_check);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let reconnect_btn = gtk4::Button::with_label("Reconnect now");
        {
            let ws_c = ws_shared.clone(); let bo_c = backoff_shared.clone();
            reconnect_btn.connect_clicked(move |_| {
                *ws_c.borrow_mut() = None;
                bo_c.set(0);
            });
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

        // 1s tick; actual PPSSPP poll every `poll_secs` -> redraw only on change
        let area2 = area.clone();
        let area_s2 = area_s.clone();
        let ws_t = ws_shared.clone();
        let bo_t = backoff_shared.clone();
        let poll_t = poll_secs.clone();
        let status_t = status_text.clone();
        let status_label_t = status_label.clone();
        let mut tick: u32 = 0;
        glib::timeout_add_seconds_local(1, move || {
            // PPSSPP's debugger leaks a handler thread per abruptly-closed
            // connection, so never reconnect-storm: on failure drop the
            // socket and wait 10s before retrying (one persistent conn).
            tick += 1;
            if tick < poll_t.get() { return glib::ControlFlow::Continue; }
            tick = 0;
            let set_status = |txt: &str, status_t: &Rc<RefCell<String>>, lbl: &gtk4::Label| {
                if *status_t.borrow() != txt {
                    *status_t.borrow_mut() = txt.to_string();
                    lbl.set_text(txt);
                }
            };
            if bo_t.get() > 0 {
                bo_t.set(bo_t.get() - 1);
                set_status("PPSSPP: reconnecting…", &status_t, &status_label_t);
                return glib::ControlFlow::Continue;
            }
            let m = { let mut ws = ws_t.borrow_mut(); poll(&mut ws) };
            let connected = m.is_some();
            if !connected { *ws_t.borrow_mut() = None; bo_t.set(9); }
            set_status(if connected { "PPSSPP: connected" } else { "PPSSPP: not found (retrying)" }, &status_t, &status_label_t);
            let m = m.unwrap_or_default();
            if *state.borrow() != m {
                *state.borrow_mut() = m;
                area2.queue_draw();
                area_s2.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    });

    let _ = app.run_with_args(&[] as &[&str]);
}
