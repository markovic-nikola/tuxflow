//! A private X server and the hands that work it: XTest keys and clicks,
//! window lookup by pid, screenshots.
//!
//! Every input goes through XTest on THIS connection to a standalone
//! `Xvfb` the harness started. There is no window manager, so nothing
//! gives the app focus on its own: `focus` calls `XSetInputFocus` on its
//! toplevel before every input, or the keys land nowhere and the test
//! reads as "the app ignored me".

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    self, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, ImageFormat, InputFocus,
    MapState, Window,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

/// The screen every test sees. The app's window is seeded at 1200x800
/// (state.toml), and with no WM it sits at 0,0, so screenshot pixels are
/// click coordinates.
pub const SCREEN_W: u16 = 1280;
pub const SCREEN_H: u16 = 860;

pub struct Display {
    xvfb: Child,
    pub name: String,
    conn: RustConnection,
    root: Window,
    /// keysym → (keycode, needs Shift).
    keymap: HashMap<u32, (u8, bool)>,
}

impl Display {
    /// Start `Xvfb` on the first free display (`-displayfd` picks it and
    /// tells us which), and connect.
    pub fn start() -> Display {
        let mut xvfb = Command::new("Xvfb")
            .args(["-displayfd", "1", "-nolisten", "tcp", "-screen", "0"])
            .arg(format!("{SCREEN_W}x{SCREEN_H}x24"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("Xvfb not found — install xvfb");
        let mut line = String::new();
        BufReader::new(xvfb.stdout.take().unwrap())
            .read_line(&mut line)
            .expect("Xvfb printed no display number");
        let num: u32 = line
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("Xvfb said {line:?}"));
        let name = format!(":{num}");
        let (conn, screen) = x11rb::connect(Some(&name)).expect("connect to Xvfb");
        let setup = conn.setup();
        let root = setup.roots[screen].root;
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = conn
            .get_keyboard_mapping(min, max - min + 1)
            .unwrap()
            .reply()
            .unwrap();
        let per = map.keysyms_per_keycode as usize;
        let mut keymap = HashMap::new();
        for (i, syms) in map.keysyms.chunks(per).enumerate() {
            let code = min + i as u8;
            if let Some(&s) = syms.first()
                && s != 0
            {
                keymap.entry(s).or_insert((code, false));
            }
            if let Some(&s) = syms.get(1)
                && s != 0
            {
                keymap.entry(s).or_insert((code, true));
            }
        }
        Display {
            xvfb,
            name,
            conn,
            root,
            keymap,
        }
    }

    fn atom(&self, name: &str) -> u32 {
        self.conn
            .intern_atom(false, name.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    /// The mapped toplevel whose `_NET_WM_PID` is `pid`.
    pub fn window_of(&self, pid: u32) -> Option<Window> {
        let net_wm_pid = self.atom("_NET_WM_PID");
        let tree = self.conn.query_tree(self.root).ok()?.reply().ok()?;
        tree.children.into_iter().find(|&w| {
            let viewable = self
                .conn
                .get_window_attributes(w)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE);
            viewable
                && self
                    .conn
                    .get_property(false, w, net_wm_pid, AtomEnum::CARDINAL, 0, 1)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .and_then(|r| r.value32().and_then(|mut v| v.next()))
                    == Some(pid)
        })
    }

    /// How many mapped toplevels carry a `_NET_WM_PID` at all — the
    /// single-instance check counts app windows with it.
    pub fn app_windows(&self) -> usize {
        let net_wm_pid = self.atom("_NET_WM_PID");
        let Ok(tree) = self.conn.query_tree(self.root).unwrap().reply() else {
            return 0;
        };
        tree.children
            .into_iter()
            .filter(|&w| {
                self.conn
                    .get_window_attributes(w)
                    .unwrap()
                    .reply()
                    .is_ok_and(|a| a.map_state == MapState::VIEWABLE)
                    && self
                        .conn
                        .get_property(false, w, net_wm_pid, AtomEnum::CARDINAL, 0, 1)
                        .unwrap()
                        .reply()
                        .is_ok_and(|r| r.value_len > 0)
            })
            .count()
    }

    /// The window's title (`_NET_WM_NAME`), which the app keeps as
    /// `TuxFlow - <project>: <selected process>`.
    pub fn title(&self, w: Window) -> String {
        let utf8 = self.atom("UTF8_STRING");
        let name = self.atom("_NET_WM_NAME");
        self.conn
            .get_property(false, w, name, utf8, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .unwrap_or_default()
    }

    pub fn geometry(&self, w: Window) -> (i16, i16, u16, u16) {
        let g = self.conn.get_geometry(w).unwrap().reply().unwrap();
        (g.x, g.y, g.width, g.height)
    }

    /// One round trip: every request before it has been processed.
    fn sync(&self) {
        let _ = self.conn.get_input_focus().unwrap().reply();
    }

    pub fn focus(&self, w: Window) {
        self.conn
            .set_input_focus(InputFocus::PARENT, w, x11rb::CURRENT_TIME)
            .unwrap();
        self.sync();
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) {
        self.conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.root, x, y, 0)
            .unwrap();
    }

    fn keycode(&self, keysym: u32) -> (u8, bool) {
        *self
            .keymap
            .get(&keysym)
            .unwrap_or_else(|| panic!("no keycode for keysym {keysym:#x}"))
    }

    fn press_release(&self, keysyms: &[u32]) {
        let mut codes = Vec::new();
        for &k in keysyms {
            let (code, shift) = self.keycode(k);
            if shift && !keysyms.contains(&SHIFT_L) {
                codes.push(self.keycode(SHIFT_L).0);
            }
            codes.push(code);
        }
        for &c in &codes {
            self.fake(xproto::KEY_PRESS_EVENT, c, 0, 0);
        }
        for &c in codes.iter().rev() {
            self.fake(xproto::KEY_RELEASE_EVENT, c, 0, 0);
        }
        self.sync();
        // Give winit a beat to read each key before the next one: a burst
        // arrives fine, but a chord's release racing the next press has
        // shown up as a stuck modifier.
        std::thread::sleep(Duration::from_millis(12));
    }

    /// A chord in the app's own spelling: `Ctrl+Alt+S`, `Ctrl+,`,
    /// `Shift+Return`, `Escape`.
    pub fn chord(&self, chord: &str) {
        let parts: Vec<&str> = match chord.strip_suffix("++") {
            Some(mods) => mods.split('+').chain(["+"]).collect(),
            None => chord.split('+').collect(),
        };
        let syms: Vec<u32> = parts.into_iter().map(keysym_named).collect();
        self.press_release(&syms);
    }

    /// Types `text` key by key (`\n` is Return).
    pub fn type_text(&self, text: &str) {
        for ch in text.chars() {
            let sym = match ch {
                '\n' => RETURN,
                c if (' '..='~').contains(&c) => c as u32,
                c => panic!("type_text: no keysym for {c:?}"),
            };
            self.press_release(&[sym]);
        }
    }

    pub fn move_to(&self, x: i16, y: i16) {
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, x, y);
        self.sync();
    }

    pub fn click(&self, x: i16, y: i16) {
        self.button(1, x, y);
    }

    /// Turns the wheel down `notches` times at (`x`, `y`).
    pub fn wheel_down(&self, x: i16, y: i16, notches: usize) {
        for _ in 0..notches {
            self.button(5, x, y);
        }
    }

    /// Presses the left button at `from`, moves to `to` in small steps (a
    /// drag is recognised by distance, and a hover target by where the
    /// pointer passes), and releases there.
    pub fn drag(&self, from: (i16, i16), to: (i16, i16)) {
        self.move_to(from.0, from.1);
        std::thread::sleep(Duration::from_millis(50));
        self.fake(xproto::BUTTON_PRESS_EVENT, 1, 0, 0);
        self.sync();
        let steps = 16;
        for i in 1..=steps {
            let x = from.0 + (to.0 - from.0) * i / steps;
            let y = from.1 + (to.1 - from.1) * i / steps;
            std::thread::sleep(Duration::from_millis(25));
            self.move_to(x, y);
        }
        std::thread::sleep(Duration::from_millis(150));
        self.fake(xproto::BUTTON_RELEASE_EVENT, 1, 0, 0);
        self.sync();
        std::thread::sleep(Duration::from_millis(50));
    }

    pub fn right_click(&self, x: i16, y: i16) {
        self.button(3, x, y);
    }

    fn button(&self, button: u8, x: i16, y: i16) {
        // From a pixel aside, so the move is never a no-op: X reports no
        // motion for a move to where the pointer already is, and the app
        // places a context menu at the last position it was TOLD about —
        // a right-click repeated in place on a window that had not seen
        // the first one opened its menu at (0, 0).
        self.move_to(x.saturating_sub(1), y);
        self.move_to(x, y);
        std::thread::sleep(Duration::from_millis(30));
        self.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0);
        self.sync();
        std::thread::sleep(Duration::from_millis(30));
        self.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0);
        self.sync();
        std::thread::sleep(Duration::from_millis(30));
    }

    /// The app's real close path (`WM_DELETE_WINDOW`), not a signal.
    pub fn close(&self, w: Window) {
        let protocols = self.atom("WM_PROTOCOLS");
        let delete = self.atom("WM_DELETE_WINDOW");
        let ev = ClientMessageEvent::new(32, w, protocols, [delete, 0, 0, 0, 0]);
        let _ = self.conn.send_event(false, w, EventMask::NO_EVENT, ev);
        self.sync();
    }

    /// The whole screen as packed RGB.
    pub fn capture(&self) -> Image {
        let img = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                0,
                0,
                SCREEN_W,
                SCREEN_H,
                !0,
            )
            .unwrap()
            .reply()
            .unwrap();
        let rgb = img
            .data
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        Image {
            width: SCREEN_W as u32,
            height: SCREEN_H as u32,
            rgb,
        }
    }

    /// Waits until the screen stops changing (two captures `quiet` apart
    /// are equal), up to `limit`. Animations end; the cursor blink is
    /// the one thing that never does, hence the limit.
    pub fn settle(&self, quiet: Duration, limit: Duration) -> Image {
        let deadline = Instant::now() + limit;
        let mut last = self.capture();
        loop {
            std::thread::sleep(quiet);
            let now = self.capture();
            if now.rgb == last.rgb || Instant::now() > deadline {
                return now;
            }
            last = now;
        }
    }
}

impl Display {
    /// Takes the CLIPBOARD and serves `targets` (name → bytes) to whoever
    /// asks, until the returned owner is dropped — what a file manager
    /// does after Ctrl+C. Its own connection and thread, so the app's
    /// requests are answered while the test thread waits.
    pub fn own_clipboard(&self, targets: Vec<(&str, Vec<u8>)>) -> ClipboardOwner {
        let name = self.name.clone();
        let targets: Vec<(String, Vec<u8>)> = targets
            .into_iter()
            .map(|(t, d)| (t.to_string(), d))
            .collect();
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let flag = stop.clone();
        let thread = std::thread::spawn(move || serve_clipboard(&name, targets, flag, ready_tx));
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("clipboard owner did not take the selection");
        ClipboardOwner {
            stop,
            thread: Some(thread),
        }
    }
}

pub struct ClipboardOwner {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve_clipboard(
    display: &str,
    targets: Vec<(String, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<()>,
) {
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

    let (conn, screen) = x11rb::connect(Some(display)).expect("clipboard connection");
    let root = conn.setup().roots[screen].root;
    let atom = |n: &str| {
        conn.intern_atom(false, n.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let clipboard = atom("CLIPBOARD");
    let targets_atom = atom("TARGETS");
    let served: Vec<(u32, Vec<u8>)> = targets.iter().map(|(t, d)| (atom(t), d.clone())).collect();
    let win = conn.generate_id().unwrap();
    conn.create_window(
        0,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    conn.set_selection_owner(win, clipboard, x11rb::CURRENT_TIME)
        .unwrap();
    let owner = conn
        .get_selection_owner(clipboard)
        .unwrap()
        .reply()
        .unwrap()
        .owner;
    assert_eq!(owner, win, "could not take the CLIPBOARD");
    let _ = ready.send(());
    while !stop.load(Ordering::SeqCst) {
        let Ok(event) = conn.poll_for_event() else {
            return;
        };
        let Some(Event::SelectionRequest(req)) = event else {
            if event.is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
            continue;
        };
        answer(&conn, &served, targets_atom, &req);
    }
}

/// Answers one `SelectionRequest` from `served` (target atom → bytes),
/// TARGETS included.
fn answer(
    conn: &RustConnection,
    served: &[(u32, Vec<u8>)],
    targets_atom: u32,
    req: &xproto::SelectionRequestEvent,
) {
    use x11rb::protocol::xproto::{PropMode, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent};
    use x11rb::wrapper::ConnectionExt as _;
    // Obsolete clients name no property: answer on the target.
    let property = if req.property == 0 {
        req.target
    } else {
        req.property
    };
    let answered = if req.target == targets_atom {
        let mut list: Vec<u32> = served.iter().map(|(a, _)| *a).collect();
        list.push(targets_atom);
        conn.change_property32(
            PropMode::REPLACE,
            req.requestor,
            property,
            AtomEnum::ATOM,
            &list,
        )
        .unwrap();
        true
    } else if let Some((target, data)) = served.iter().find(|(a, _)| *a == req.target) {
        conn.change_property8(PropMode::REPLACE, req.requestor, property, *target, data)
            .unwrap();
        true
    } else {
        false
    };
    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: if answered { property } else { 0 },
    };
    let _ = conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify);
    let _ = conn.flush();
}

impl Display {
    /// Drops `uris` on `target` at root position (`x`, `y`) the way a
    /// file manager does: XDND version 5 from a window of its own
    /// (Enter, Position, Drop on the target's Status, the uri-list served
    /// as `XdndSelection`), on its own connection. True once the target
    /// says Finished; false if it never does within 10 s.
    pub fn drop_files(&self, target: Window, x: i16, y: i16, uris: &[String]) -> bool {
        use x11rb::protocol::Event;
        use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

        let list: String = uris.iter().map(|u| format!("{u}\r\n")).collect();
        let (conn, screen) = x11rb::connect(Some(&self.name)).expect("dnd connection");
        let root = conn.setup().roots[screen].root;
        let atom = |n: &str| {
            conn.intern_atom(false, n.as_bytes())
                .unwrap()
                .reply()
                .unwrap()
                .atom
        };
        let selection = atom("XdndSelection");
        let (enter, position, status, drop, finished) = (
            atom("XdndEnter"),
            atom("XdndPosition"),
            atom("XdndStatus"),
            atom("XdndDrop"),
            atom("XdndFinished"),
        );
        let copy = atom("XdndActionCopy");
        let uri_list = atom("text/uri-list");
        let served = vec![(uri_list, list.into_bytes())];
        let targets_atom = atom("TARGETS");
        let win = conn.generate_id().unwrap();
        conn.create_window(
            0,
            win,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )
        .unwrap();
        conn.set_selection_owner(win, selection, x11rb::CURRENT_TIME)
            .unwrap();
        let send = |kind: u32, data: [u32; 5]| {
            let ev = ClientMessageEvent::new(32, target, kind, data);
            conn.send_event(false, target, EventMask::NO_EVENT, ev)
                .unwrap();
            conn.flush().unwrap();
        };
        send(enter, [win, 5 << 24, uri_list, 0, 0]);
        let pos = ((x as u32) << 16) | (y as u16 as u32);
        send(position, [win, 0, pos, 0, copy]);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut dropped = false;
        while Instant::now() < deadline {
            match conn.poll_for_event() {
                Ok(Some(Event::ClientMessage(m))) if m.type_ == status && !dropped => {
                    let accepted = m.data.as_data32()[1] & 1 == 1;
                    assert!(accepted, "the app refused the drop");
                    send(drop, [win, 0, 0, 0, 0]);
                    dropped = true;
                }
                Ok(Some(Event::ClientMessage(m))) if m.type_ == finished => return true,
                Ok(Some(Event::SelectionRequest(req))) => {
                    answer(&conn, &served, targets_atom, &req)
                }
                Ok(Some(_)) => {}
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => return false,
            }
        }
        false
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.xvfb.kill();
        let _ = self.xvfb.wait();
    }
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Image {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 3) as usize;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// Centre of the pixels within `tol` (per channel) of `rgb` inside a
    /// rectangle, when there are at least `min` of them. Finds a chip by
    /// its semantic colour wherever the fonts put it.
    pub fn find(
        &self,
        (x, y, w, h): (u32, u32, u32, u32),
        rgb: [u8; 3],
        tol: u8,
        min: usize,
    ) -> Option<(i16, i16)> {
        let (mut sx, mut sy, mut n) = (0u64, 0u64, 0usize);
        for yy in y..(y + h).min(self.height) {
            for xx in x..(x + w).min(self.width) {
                let p = self.pixel(xx, yy);
                if (0..3).all(|i| p[i].abs_diff(rgb[i]) <= tol) {
                    sx += xx as u64;
                    sy += yy as u64;
                    n += 1;
                }
            }
        }
        (n >= min).then(|| ((sx / n as u64) as i16, (sy / n as u64) as i16))
    }

    /// The lines of text in a rectangle, top to bottom, as (first, last)
    /// pixel rows: runs of rows holding a pixel with a channel above
    /// `min` — the brightest channel, so red text counts like white.
    /// Tells menu items apart by what is drawn, not by a line height
    /// that moves with the fonts.
    pub fn text_lines(&self, (x, y, w, h): (u32, u32, u32, u32), min: u8) -> Vec<(u32, u32)> {
        let mut lines = Vec::new();
        let mut open: Option<u32> = None;
        for yy in y..(y + h).min(self.height) {
            let lit = (x..(x + w).min(self.width))
                .any(|xx| self.pixel(xx, yy).into_iter().max().unwrap_or(0) > min);
            match (lit, open) {
                (true, None) => open = Some(yy),
                (false, Some(top)) => {
                    lines.push((top, yy - 1));
                    open = None;
                }
                _ => {}
            }
        }
        if let Some(top) = open {
            lines.push((top, (y + h).min(self.height) - 1));
        }
        lines
    }

    /// Whether a rectangle differs from the same one in `other`.
    pub fn differs(&self, other: &Image, (x, y, w, h): (u32, u32, u32, u32)) -> bool {
        (y..(y + h).min(self.height)).any(|yy| {
            (x..(x + w).min(self.width)).any(|xx| self.pixel(xx, yy) != other.pixel(xx, yy))
        })
    }

    /// Mean luminance (0–255) of a rectangle.
    pub fn luma(&self, x: u32, y: u32, w: u32, h: u32) -> f64 {
        let mut sum = 0.0;
        for yy in y..y + h {
            for xx in x..x + w {
                let [r, g, b] = self.pixel(xx, yy);
                sum += 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64;
            }
        }
        sum / (w * h) as f64
    }

    pub fn save(&self, path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), self.width, self.height);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&self.rgb)
            .unwrap();
    }
}

const SHIFT_L: u32 = 0xffe1;
const RETURN: u32 = 0xff0d;

fn keysym_named(name: &str) -> u32 {
    match name {
        "Ctrl" | "Control" => 0xffe3,
        "Shift" => SHIFT_L,
        "Alt" => 0xffe9,
        "Super" => 0xffeb,
        "Return" | "Enter" => RETURN,
        "Escape" | "Esc" => 0xff1b,
        "Tab" => 0xff09,
        "BackSpace" | "Backspace" => 0xff08,
        "Delete" => 0xffff,
        "Home" => 0xff50,
        "Left" => 0xff51,
        "Up" => 0xff52,
        "Right" => 0xff53,
        "Down" => 0xff54,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "End" => 0xff57,
        "Space" | "space" => 0x20,
        "Plus" => 0x2b,
        f if f.len() > 1 && f.starts_with('F') && f[1..].parse::<u32>().is_ok() => {
            0xffbe + f[1..].parse::<u32>().unwrap() - 1
        }
        c if c.chars().count() == 1 => {
            let ch = c.chars().next().unwrap();
            // Letters by their unshifted keysym: a chord names Shift itself.
            ch.to_ascii_lowercase() as u32
        }
        other => panic!("unknown key name {other:?}"),
    }
}
