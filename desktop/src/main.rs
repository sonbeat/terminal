#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod caption;
mod icon;
mod log;
mod mcp;
mod sftp;
mod term;
mod theme;
mod ui;

use eframe::egui::*;
use egui_phosphor::regular as ic;
use kick::ssh;
use kick::vault::{self, Host, Vault};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use term::{Session, State};
use theme::*;
use ui::{Confirm, Kind, button, button_w, field, label};

const TITLE_H: f32 = 48.0;
const NAV_W: f32 = 210.0;
const PANEL_W: f32 = 380.0;

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Hosts,
    Keys,
    Log,
    Settings,
}

#[derive(PartialEq)]
enum Stage {
    Login,
    Waiting,
    Unlock,
    Main,
}

enum Done {
    Vault(Vault, Option<(&'static str, String)>),
    Email(String),
    Msg(&'static str),
}

enum Panel {
    Host { old: Option<String>, h: Host, port: String, auth: usize },
    Key { old: Option<vault::Key>, k: vault::Key, target: Option<usize> },
}

enum Act {
    DelHost(String),
    DelKey(String),
    ClearLog,
    Local,
    Trust(Id, String, u16),
    Sftp(Id, sftp::Op),
    Claude(mcp::Req),
    Logout,
}

#[derive(Clone, Copy)]
enum CardHit {
    Open,
    Files,
    Edit,
    Delete,
}

struct App {
    ctx: Context,
    rt: tokio::runtime::Runtime,
    tx: Sender<Result<Done, String>>,
    rx: Receiver<Result<Done, String>>,
    busy: usize,
    stage: Stage,
    email: Option<String>,
    vault: Vault,
    page: Page,
    tabs: Vec<Session>,
    active: Option<usize>,
    next_id: u64,
    search: String,
    panel: Option<Panel>,
    confirm: Option<Confirm<Act>>,
    toast: Option<(String, bool, Instant)>,
    master: String,
    err: String,
    mcp: Option<mcp::Server>,
    was_focused: bool,
    test_typed: bool,
    icon: usize,
    log: Vec<log::Entry>,
    log_q: String,
    api: String,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let (look, icon, lang) = theme::prefs();
        theme::set_lang(lang);
        theme::install(&cc.egui_ctx, look);
        caption::install(cc);
        let (tx, rx) = channel();
        if vault::get_secret("session").is_some() && vault::saved_api().is_empty() {
            vault::set_api(&vault::api()).ok();
        }
        let mut app = App {
            ctx: cc.egui_ctx.clone(),
            rt: tokio::runtime::Runtime::new().expect("tokio"),
            tx,
            rx,
            busy: 0,
            stage: if vault::ready() { Stage::Main } else { Stage::Login },
            api: vault::saved_api(),
            email: vault::email(),
            vault: Vault::default(),
            page: Page::Hosts,
            tabs: vec![],
            active: None,
            next_id: 0,
            search: String::new(),
            panel: None,
            confirm: None,
            toast: None,
            master: String::new(),
            err: String::new(),
            mcp: None,
            was_focused: true,
            test_typed: false,
            icon,
            log: log::load(),
            log_q: String::new(),
        };
        if mcp::enabled() {
            app.mcp_toggle(true);
        }
        match std::env::var("KICK_TEST_DEMO").as_deref() {
            Ok(page) => app.demo(page),
            _ if app.stage == Stage::Main => app.job(|| Ok(Done::Vault(vault::load()?, None))),
            _ => {}
        }
        app
    }

    // Chụp kiểm tra UI không cần đăng nhập: KICK_TEST_DEMO=hosts|keys|panel|login
    fn demo(&mut self, page: &str) {
        let host = |n: &str, u: &str| Host { name: n.into(), host: format!("{n}.example.com"), port: 22, user: u.into(), tmux: true, ..Default::default() };
        self.vault.hosts = vec![host("web-01", "root"), host("api", "deploy"), host("database", "root"), host("staging", "ubuntu")];
        self.vault.keys = ["laptop", "macbook"].iter().filter_map(|n| vault::keygen(n).ok()).collect();
        self.email = Some("demo@kick.vn".into());
        self.stage = Stage::Main;
        match page {
            "keys" => self.page = Page::Keys,
            "panel" => self.open_host(self.vault.hosts.first().cloned()),
            "key" => {
                self.page = Page::Keys;
                self.open_key(self.vault.keys.first().cloned());
            }
            "newkey" => {
                self.page = Page::Keys;
                self.open_key(None);
            }
            "login" => self.stage = Stage::Login,
            "local" => {
                self.email = None;
                self.page = Page::Settings;
            }
            "unlock" => self.stage = Stage::Unlock,
            "settings" => self.page = Page::Settings,
            "log" => {
                self.page = Page::Log;
                self.log(false, tr("Đã đăng nhập", "Signed in"), "demo@kick.vn");
                self.log(false, tr("Đã kết nối", "Connected"), "web-01");
                self.log(true, tr("Mất kết nối", "Connection lost"), "web-01 · đứt kết nối");
                self.log(false, tr("Đã lưu khoá", "Key saved"), "laptop");
            }
            "term" | "sftp" => {
                let spec = std::env::var("KICK_TEST_SSH").unwrap_or_default();
                let (cred, addr) = spec.rsplit_once('@').unwrap_or(("root:", &spec));
                let (user, password) = cred.split_once(':').unwrap_or((cred, ""));
                let (h, port) = addr.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap_or(22))).unwrap_or((addr, 22));
                self.vault.hosts.push(Host { name: "prod".into(), host: h.into(), port, user: user.into(), password: password.into(), tmux: true, ..Default::default() });
                self.connect("prod");
                if page == "sftp" {
                    self.toggle_files(0);
                }
            }
            _ => {}
        }
    }

    fn job(&mut self, f: impl FnOnce() -> anyhow::Result<Done> + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.busy += 1;
        std::thread::spawn(move || {
            tx.send(f().map_err(|e| format!("{e:#}"))).ok();
            ctx.request_repaint();
        });
    }

    fn log(&mut self, bad: bool, what: &str, on: &str) {
        let e = log::Entry::new(bad, what, on);
        log::add(&e);
        self.log.push(e);
    }

    fn track(&mut self) {
        let mut out = vec![];
        for s in &mut self.tabs {
            if let Some(f) = &s.files {
                out.extend(f.events().into_iter().map(|(bad, what, on)| (bad, what, format!("{} · {on}", s.name))));
            }
            let st = s.state();
            if std::mem::discriminant(&st) == std::mem::discriminant(&s.seen) {
                continue;
            }
            match &st {
                State::Ready => {
                    s.since.get_or_insert_with(Instant::now);
                    out.push((false, tr("Đã kết nối", "Connected"), s.name.clone()));
                }
                State::Lost(e, _) => out.push((true, tr("Mất kết nối", "Connection lost"), format!("{} · {e}", s.name))),
                State::Failed(e) => out.push((true, tr("Không kết nối được", "Could not connect"), format!("{} · {e}", s.name))),
                State::Closed => out.extend(s.ended()),
                State::Connecting => {}
            }
            s.seen = st;
        }
        out.into_iter().for_each(|(bad, what, on)| self.log(bad, what, &on));
    }

    fn edit(&mut self, msg: &'static str, on: impl Into<String>, f: impl FnOnce(&mut Vault) -> anyhow::Result<()> + Send + 'static) {
        let on = on.into();
        self.job(move || {
            let mut v = vault::load_fresh()?;
            f(&mut v)?;
            vault::save(&v)?;
            Ok(Done::Vault(v, Some((msg, on))))
        });
    }

    fn toast(&mut self, s: impl Into<String>, err: bool) {
        self.toast = Some((s.into(), err, Instant::now()));
    }

    fn poll(&mut self) {
        while let Ok(r) = self.rx.try_recv() {
            self.busy = self.busy.saturating_sub(1);
            match r {
                Ok(Done::Vault(v, msg)) => {
                    self.vault = v;
                    if self.stage != Stage::Main {
                        self.stage = Stage::Main;
                    }
                    self.master.clear();
                    self.err.clear();
                    if let Some((m, on)) = msg {
                        self.log(false, m, &on);
                        self.toast(m, false);
                    }
                }
                Ok(Done::Email(e)) => {
                    self.log(false, tr("Đã đăng nhập", "Signed in"), &e);
                    self.email = Some(e);
                    self.stage = Stage::Waiting;
                    self.job(|| Ok(Done::Vault(vault::go_cloud()?, None)));
                }
                Ok(Done::Msg(m)) => self.toast(m, false),
                Err(e) if e.contains(vault::need_master()) => self.stage = Stage::Unlock,
                Err(e) if self.stage == Stage::Unlock => self.err = e,
                Err(e) if self.stage == Stage::Waiting => {
                    self.back();
                    self.toast(e, true);
                }
                Err(e) => {
                    if e.contains("kick login") {
                        self.stage = Stage::Login;
                    }
                    self.toast(e, true);
                }
            }
        }
    }

    fn host_key(&mut self, name: &str) -> Option<(Host, Option<vault::Key>)> {
        let h = self.vault.hosts.iter().find(|h| h.name == name).cloned()?;
        let k = self.vault.keys.iter().find(|k| k.name == h.key).cloned();
        if k.is_none() && !h.key.is_empty() {
            self.toast(format!("{} {}", tr("Không có khoá", "Missing key"), h.key), true);
            return None;
        }
        Some((h, k))
    }

    fn toggle_files(&mut self, i: usize) {
        if self.tabs[i].files.is_none() {
            let Some((h, k)) = self.host_key(&self.tabs[i].name.clone()) else { return };
            self.tabs[i].files = Some(sftp::Files::open(self.rt.handle(), &self.ctx, h, k));
        }
        let s = &mut self.tabs[i];
        s.show_files = !s.show_files;
        if !s.show_files {
            s.focus(&self.ctx);
        }
    }

    fn connect(&mut self, name: &str) {
        let Some((h, k)) = self.host_key(name) else { return };
        self.next_id += 1;
        let s = Session::open(self.rt.handle(), &self.ctx, h, k, self.next_id);
        s.focus(&self.ctx);
        self.tabs.push(s);
        self.active = Some(self.tabs.len() - 1);
    }

    fn open_host(&mut self, h: Option<Host>) {
        let old = h.as_ref().map(|h| h.name.clone());
        let h = h.unwrap_or(Host { port: 22, user: "root".into(), tmux: true, ..Default::default() });
        let auth = (!h.key.is_empty()) as usize;
        self.panel = Some(Panel::Host { old, port: h.port.to_string(), h, auth });
    }

    // "ssh user@host:port", "user@host" hoặc tên host
    fn quick(&mut self) {
        let q = self.search.trim().trim_start_matches("ssh ").trim().to_string();
        if q.is_empty() {
            return;
        }
        if self.vault.hosts.iter().any(|h| h.name == q) {
            return self.connect(&q);
        }
        let (user, rest) = q.split_once('@').unwrap_or(("root", &q));
        let (host, port) = rest.rsplit_once(':').and_then(|(h, p)| Some((h, p.parse().ok()?))).unwrap_or((rest, 22));
        if let Some(h) = self.vault.hosts.iter().find(|h| h.host == host && h.user == user && h.port == port) {
            return self.connect(&h.name.clone());
        }
        let hits = self.filtered();
        if hits.len() == 1 && !q.contains('@') {
            return self.connect(&hits[0].name.clone());
        }
        let h = Host { name: host.into(), host: host.into(), port, user: user.into(), tmux: true, ..Default::default() };
        self.panel = Some(Panel::Host { old: None, port: port.to_string(), h, auth: 0 });
    }

    fn filtered(&self) -> Vec<&Host> {
        let q = ui::fold(&self.search);
        self.vault.hosts.iter().filter(|h| q.is_empty() || [&h.name, &h.host, &h.user].iter().any(|s| ui::fold(s).contains(&q))).collect()
    }

    fn end_all(&mut self) {
        let out: Vec<_> = self.tabs.iter_mut().filter_map(Session::ended).collect();
        out.into_iter().for_each(|(bad, what, on)| self.log(bad, what, &on));
    }

    fn close_tab(&mut self, i: usize) {
        if let Some((bad, what, on)) = self.tabs.remove(i).ended() {
            self.log(bad, what, &on);
        }
        self.active = match self.active {
            Some(a) if a == i => (!self.tabs.is_empty()).then(|| i.min(self.tabs.len() - 1)),
            Some(a) if a > i => Some(a - 1),
            a => a,
        };
    }

    fn run(&mut self, a: Act) {
        match a {
            Act::DelHost(n) => {
                self.panel = None;
                self.edit(tr("Đã xoá máy chủ", "Host deleted"), n.clone(), move |v| Ok(v.hosts.retain(|h| h.name != n)));
            }
            Act::DelKey(n) => {
                self.panel = None;
                self.edit(tr("Đã xoá khoá", "Key deleted"), n.clone(), move |v| Ok(v.keys.retain(|k| k.name != n)));
            }
            Act::Sftp(id, op) => {
                if let Some(f) = self.tabs.iter_mut().find(|s| s.key() == id).and_then(|s| s.files.as_mut()) {
                    f.send(op);
                }
            }
            Act::Claude(r) => self.mcp_call(r, true),
            Act::Local => {
                let v = self.vault.clone();
                self.email = None;
                self.job(move || Ok(Done::Vault(vault::go_local(&v)?, Some((tr("Vault giờ chỉ lưu trên máy này", "Vault now lives on this device only"), String::new())))));
            }
            Act::Trust(id, host, port) => {
                if let Err(e) = ssh::trust(&host, port) {
                    return self.toast(format!("{e:#}"), true);
                }
                self.log(false, tr("Đã tin khoá mới của máy chủ", "Trusted the new host key"), &host);
                self.tabs.iter().filter(|s| s.key() == id).for_each(Session::retry);
            }
            Act::ClearLog => {
                log::clear();
                self.log.clear();
            }
            Act::Logout => {
                self.end_all();
                self.log(false, tr("Đã đăng xuất", "Signed out"), &self.email.clone().unwrap_or_default());
                vault::logout();
                self.tabs.clear();
                self.active = None;
                self.vault = Vault::default();
                self.email = None;
                self.back();
            }
        }
    }

    // Thanh tiêu đề tự vẽ: tab + nút cửa sổ
    fn title_bar(&mut self, ui: &mut Ui, r: Rect) {
        let ctx = ui.ctx().clone();
        let p = ui.painter().clone();
        let home = self.stage == Stage::Main && self.active.is_none();
        p.rect_filled(r, 0, if home { pal().workspace } else { pal().app_bg });
        let bar = ui.interact(r, Id::unique("titlebar"), Sense::click_and_drag());
        let maxed = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if bar.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maxed));
        } else if bar.drag_started_by(PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        // Cột trái thuộc sidebar: logo, ở màn terminal thì là nút về Hosts
        let col = Rect::from_min_size(r.min, vec2(NAV_W, r.height()));
        let main = self.stage == Stage::Main;
        logo(ui, pos2(col.left() + 22.0 + 11.0 * 1320.0 / 582.0, r.center().y + 2.0), 22.0, pal().text);

        let tab_h = 32.0;
        let y = r.center().y + 2.0 - tab_h / 2.0;
        let n = self.tabs.len();
        let space = r.width() - NAV_W - 140.0 - 230.0;
        let tw = if n == 0 { 180.0 } else { (space / n as f32).clamp(90.0, 200.0) };
        let mut close = None;
        let tab = |rect: Rect, active: bool, hovered: bool| {
            let rect = rect.shrink2(vec2(0.0, 1.0));
            if active {
                p.rect(rect, 8, pal().hover, Stroke::new(1.0, pal().outline), StrokeKind::Inside);
            } else if hovered {
                p.rect_filled(rect, 8, pal().hover.gamma_multiply(0.6));
            }
        };
        if main {
            if self.active.is_some() {
                let home = Rect::from_min_size(pos2(col.right() - 98.0, y + 3.0), vec2(88.0, tab_h - 6.0));
                let hr = ui.interact(home, Id::unique("tab_home"), Sense::click());
                let t = hot(hr.hovered());
                p.rect_filled(home, 7, pal().hover.gamma_multiply(t));
                p.text(home.center(), Align2::CENTER_CENTER, format!("{}  {}", ic::SQUARES_FOUR, tr("Máy chủ", "Hosts")), medium(13.0), pal().text_soft.lerp_to_gamma(pal().text, t));
                if hr.clicked() {
                    self.active = None;
                }
            }
            let mut x = col.right() + 6.0;
            for (i, s) in self.tabs.iter().enumerate() {
                let tr = Rect::from_min_size(pos2(x, y), vec2(tw, tab_h));
                let resp = ui.interact(tr, Id::unique(("tab", i)), Sense::click());
                let act = self.active == Some(i);
                tab(tr, act, resp.hovered());
                let dot = match s.state() {
                    State::Ready => pal().ok,
                    State::Failed(_) => pal().danger,
                    State::Closed => pal().muted,
                    _ => pal().warn,
                };
                p.circle_filled(pos2(tr.left() + 14.0, tr.center().y), 3.5, dot);
                let f = medium(13.0);
                p.text(pos2(tr.left() + 26.0, tr.center().y), Align2::LEFT_CENTER, fit(&p, &s.name, &f, tw - 56.0), f, if act { pal().text } else { pal().text_soft });
                let xr = Rect::from_center_size(pos2(tr.right() - 16.0, tr.center().y), vec2(20.0, 20.0));
                let xresp = ui.interact(xr, Id::unique(("tabx", i)), Sense::click());
                if act || resp.hovered() || xresp.hovered() {
                    if xresp.hovered() {
                        p.rect_filled(xr, 4, pal().outline);
                    }
                    p.text(xr.center(), Align2::CENTER_CENTER, ic::X, regular(12.0), pal().text_soft);
                }
                if xresp.clicked() || resp.middle_clicked() {
                    close = Some(i);
                } else if resp.clicked() {
                    self.active = Some(i);
                    s.focus(&ctx);
                }
                x = tr.right() + 2.0;
            }
            let plus = Rect::from_min_size(pos2(x + 4.0, y + 3.0), vec2(26.0, 24.0));
            if self.active.is_some() {
                let pr = ui.interact(plus, Id::unique("tab_plus"), Sense::click());
                if pr.hovered() {
                    p.rect_filled(plus, 6, pal().hover);
                }
                p.text(plus.center(), Align2::CENTER_CENTER, ic::PLUS, regular(14.0), pal().text_soft);
                if pr.clicked() {
                    self.active = None;
                    self.page = Page::Hosts;
                }
            }
        }
        if let Some(a) = self.active.filter(|_| main) {
            let fr = Rect::from_min_size(pos2(r.right() - 138.0 - 92.0, y + 3.0), vec2(84.0, tab_h - 6.0));
            let resp = ui.interact(fr, Id::unique("tab_sftp"), Sense::click());
            let t = hot(resp.hovered());
            p.rect_filled(fr, 7, pal().hover.gamma_multiply(t));
            p.text(fr.center(), Align2::CENTER_CENTER, format!("{}  SFTP", ic::FOLDER_OPEN), medium(13.0), if self.tabs[a].show_files { pal().accent_soft } else { pal().text_soft.lerp_to_gamma(pal().text, t) });
            if resp.clicked() {
                self.toggle_files(a);
            }
        }
        if let Some(i) = close {
            self.close_tab(i);
        }

        let mut bx = r.right() - 46.0;
        for (k, icon) in [ic::X, if maxed { ic::COPY_SIMPLE } else { ic::SQUARE }, ic::MINUS].into_iter().enumerate() {
            let br = Rect::from_min_size(pos2(bx, r.top()), vec2(46.0, r.height()));
            let resp = ui.interact(br, Id::unique(("win", k)), Sense::click());
            let hov = resp.hovered() || k == 1 && caption::hovered();
            if hov {
                p.rect_filled(br, 0, if k == 0 { pal().danger } else { pal().hover });
            }
            p.text(br.center(), Align2::CENTER_CENTER, icon, regular(14.0), if hov { pal().text } else { pal().text_soft });
            if resp.clicked() {
                ctx.send_viewport_cmd(match k {
                    0 => ViewportCommand::Close,
                    1 => ViewportCommand::Maximized(!maxed),
                    _ => ViewportCommand::Minimized(true),
                });
            }
            bx -= 46.0;
        }
    }

    // đang dùng trên máy thì về lại app
    fn back(&mut self) {
        self.email = vault::email();
        self.stage = if vault::ready() { Stage::Main } else { Stage::Login };
        if self.stage == Stage::Main {
            self.job(|| Ok(Done::Vault(vault::load()?, None)));
        }
    }

    fn sync_form(&mut self, ui: &mut Ui, w: f32) {
        ui::field_w(ui, &mut self.api, "https://terminal.example.com", false, w);
        ui.add_space(12.0);
        if ui::google_button(ui, w).clicked() {
            match vault::set_api(&self.api) {
                Ok(()) => {
                    self.api = vault::saved_api();
                    self.stage = Stage::Waiting;
                    self.job(|| Ok(Done::Email(vault::login()?)));
                }
                Err(e) => self.toast(format!("{e:#}"), true),
            }
        }
    }

    fn login(&mut self, ui: &mut Ui, r: Rect) {
        let card = Rect::from_center_size(r.center() - vec2(0.0, 30.0), vec2(360.0, 380.0));
        let mut ui = ui.new_child(UiBuilder::new().max_rect(card).layout(Layout::top_down(Align::Center)));
        let (lr, _) = ui.allocate_exact_size(vec2(160.0, 52.0), Sense::hover());
        logo(&ui, lr.center(), 52.0, pal().text);
        ui.add_space(40.0);
        match self.stage {
            Stage::Login => {
                if button_w(&mut ui, tr("Dùng trên máy này, không cần tài khoản", "Use on this device, no account"), Kind::Primary, 360.0).clicked() {
                    self.job(|| Ok(Done::Vault(vault::go_local(&Vault::default())?, None)));
                }
                ui.add_space(28.0);
                ui.label(RichText::new(tr("Đồng bộ nhiều máy qua server riêng", "Sync devices through your own server")).font(medium(13.0)).color(pal().text_soft));
                ui.add_space(8.0);
                self.sync_form(&mut ui, 360.0);
            }
            Stage::Waiting => {
                ui.horizontal(|ui| {
                    ui.add_space(86.0);
                    ui.spinner();
                    ui.label(RichText::new(if self.email.is_some() { tr("Đang mở vault…", "Opening vault…") } else { tr("Đang chờ trình duyệt…", "Waiting for browser…") }).color(pal().text_soft));
                });
                ui.add_space(16.0);
                if button_w(&mut ui, tr("Huỷ", "Cancel"), Kind::Ghost, 360.0).clicked() {
                    self.back();
                }
            }
            _ => {
                ui.label(RichText::new(self.email.clone().unwrap_or_default()).color(pal().text_soft));
                ui.add_space(6.0);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    label(ui, tr("Vault cũ: nhập master password một lần", "Old vault: enter the master password once"));
                    let f = field(ui, &mut self.master, "", true);
                    if !self.err.is_empty() {
                        ui.add_space(6.0);
                        ui.label(RichText::new(&self.err).color(pal().danger));
                    }
                    ui.add_space(16.0);
                    let go = button_w(ui, if self.busy > 0 { tr("Đang mở…", "Opening…") } else { tr("Mở khoá", "Unlock") }, Kind::Primary, 360.0).clicked() || f.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if go && self.busy == 0 && !self.master.is_empty() {
                        self.err.clear();
                        let m = self.master.clone();
                        self.job(move || {
                            vault::set_secret("master", &m)?;
                            Ok(Done::Vault(vault::go_cloud()?, Some((tr("Đã chuyển vault sang khoá tài khoản Google", "Vault now uses your Google account key"), String::new()))))
                        });
                    }
                    ui.add_space(8.0);
                    if button_w(ui, tr("Đổi tài khoản", "Switch account"), Kind::Ghost, 360.0).clicked() {
                        self.run(Act::Logout);
                    }
                });
            }
        }
    }

    fn nav(&mut self, ui: &mut Ui, r: Rect) {
        let p = ui.painter().clone();
        p.rect_filled(r, 0, pal().workspace);
        let items = [(Page::Hosts, ic::HARD_DRIVES, tr("Máy chủ", "Hosts")), (Page::Keys, ic::KEY, tr("Khoá SSH", "Keychain")), (Page::Log, ic::CLOCK_COUNTER_CLOCKWISE, tr("Nhật ký", "History")), (Page::Settings, ic::GEAR_SIX, tr("Cài đặt", "Settings"))];
        let row = |k: f32| Rect::from_min_size(pos2(r.left() + 10.0, r.top() + 24.0 + k * 44.0), vec2(r.width() - 20.0, 40.0));
        let cur = items.iter().position(|x| x.0 == self.page).unwrap_or(0);
        let y = cur as f32;
        let hover_at = ui.input(|i| i.pointer.hover_pos()).and_then(|h| (0..items.len()).find(|&k| k != cur && row(k as f32).contains(h)));
        for k in 0..items.len() {
            let t = hot(hover_at == Some(k));
            p.rect_filled(row(k as f32), 8, pal().hover.gamma_multiply(t));
        }
        p.rect_filled(row(y), 8, pal().accent_bg);
        for (k, (page, icon, name)) in items.into_iter().enumerate() {
            let ir = row(k as f32);
            let resp = ui.interact(ir, Id::unique(("nav", k)), Sense::click());
            let on = self.page == page;
            p.text(pos2(ir.left() + 14.0, ir.center().y), Align2::LEFT_CENTER, icon, filled(17.0), if on { pal().accent_soft } else { pal().text_soft });
            p.text(pos2(ir.left() + 42.0, ir.center().y), Align2::LEFT_CENTER, name, medium(14.0), if on { pal().text } else { pal().text_soft });
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() && !on {
                self.page = page;
                self.panel = None;
            }
        }
        if self.busy > 0 {
            let mut c = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(pos2(r.left() + 20.0, r.bottom() - 40.0), vec2(30.0, 30.0))));
            c.spinner();
        }
    }

    fn cards(&mut self, ui: &mut Ui, items: Vec<(String, String, &'static str, bool)>, connect: bool, mut on: impl FnMut(&mut Self, usize, CardHit)) {
        let (gap, h) = (14.0, 76.0);
        let w = ui.available_width();
        let n = (((w + gap) / (280.0 + gap)) as usize).max(1);
        let cw = (w - gap * (n - 1) as f32) / n as f32;
        let rows = items.len().div_ceil(n);
        let (area, _) = ui.allocate_exact_size(vec2(w, rows as f32 * (h + gap) + 4.0), Sense::hover());
        let ctx = ui.ctx().clone();
        for (i, (name, sub, icon, live)) in items.iter().enumerate() {
            let base = Rect::from_min_size(area.min + vec2((i % n) as f32 * (cw + gap), 4.0 + (i / n) as f32 * (h + gap)), vec2(cw, h));
            let id = ui.scope_id().with(("card", name));
            let resp = ui.interact(base, id, Sense::click());
            let t = hot(resp.contains_pointer());
            let cr = base;
            let p = ui.painter();
            let fill = pal().surface;
            p.rect(cr, 14, fill, Stroke::new(1.0, pal().border.lerp_to_gamma(pal().accent, t)), StrokeKind::Inside);
            let tile = Rect::from_min_size(cr.min + vec2(16.0, 16.0), vec2(44.0, 44.0));
            p.rect_filled(tile, 12, pal().accent_bg);
            p.text(tile.center(), Align2::CENTER_CENTER, *icon, regular(22.0), pal().accent_soft);
            if *live {
                p.circle(tile.right_bottom() - vec2(3.0, 3.0), 5.5, pal().ok, Stroke::new(2.5, fill));
            }
            let tx = tile.right() + 14.0;
            let tw = cr.right() - tx - 16.0;
            let f = semibold(15.0);
            p.text(pos2(tx, cr.top() + 28.0), Align2::LEFT_CENTER, fit(p, name, &f, tw), f, pal().text);
            p.text(pos2(tx, cr.top() + 49.0), Align2::LEFT_CENTER, fit(p, sub, &regular(12.5), tw), regular(12.5), pal().muted);

            // Nút hiện khi rê chuột hoặc đang chọn, che chữ bằng dải mờ
            let k = t;
            let cb = Rect::from_min_size(pos2(cr.right() - 90.0, cr.center().y - 16.0), vec2(76.0, 32.0));
            let er = Rect::from_center_size(pos2(if connect { cb.left() - 22.0 } else { cr.right() - 30.0 }, cr.center().y), vec2(32.0, 32.0));
            let mut hit = None;
            if k > 0.01 {
                let left = er.left() - 8.0;
                let c = fill.gamma_multiply(k);
                let g = Rect::from_min_max(pos2(left - 28.0, cr.top() + 1.0), pos2(left, cr.bottom() - 1.0));
                let mut m = Mesh::default();
                for (pt, col) in [(g.left_top(), Color32::TRANSPARENT), (g.right_top(), c), (g.right_bottom(), c), (g.left_bottom(), Color32::TRANSPARENT)] {
                    m.colored_vertex(pt, col);
                }
                m.add_triangle(0, 1, 2);
                m.add_triangle(0, 2, 3);
                p.add(m);
                p.rect_filled(Rect::from_min_max(pos2(left, cr.top() + 1.0), cr.right_bottom() - vec2(1.0, 1.0)), CornerRadius { ne: 13, se: 13, ..Default::default() }, c);
                let eresp = ui.interact(er, id.with("edit"), Sense::click());
                let eh = hot(eresp.hovered());
                p.rect_filled(er, 8, pal().outline.gamma_multiply(eh * k));
                p.text(er.center(), Align2::CENTER_CENTER, ic::PENCIL_SIMPLE, regular(16.0), pal().text_soft.gamma_multiply(k));
                if eresp.clicked() {
                    hit = Some(CardHit::Edit);
                }
                if connect {
                    let cresp = ui.interact(cb, id.with("go"), Sense::click());
                    let ch = hot(cresp.hovered());
                    p.rect(cb, 8, pal().field.lerp_to_gamma(pal().outline, ch).gamma_multiply(k), Stroke::new(1.0, pal().outline.gamma_multiply(k)), StrokeKind::Inside);
                    p.text(cb.center(), Align2::CENTER_CENTER, tr("Kết nối", "Connect"), medium(13.0), pal().text.gamma_multiply(k));
                    if cresp.clicked() {
                        hit = Some(CardHit::Open);
                    }
                }
            }
            if resp.contains_pointer() {
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            if hit.is_none() && if connect { resp.double_clicked() } else { resp.clicked() } {
                hit = Some(CardHit::Open);
            }
            if let Some(hh) = hit {
                on(self, i, hh);
            }
            resp.context_menu(|ui| {
                for (label, hit) in [(if connect { tr("Kết nối", "Connect") } else { tr("Mở", "Open") }, CardHit::Open), ("SFTP", CardHit::Files), (tr("Sửa", "Edit"), CardHit::Edit), (tr("Xoá", "Delete"), CardHit::Delete)] {
                    if !connect && matches!(hit, CardHit::Files) {
                        continue;
                    }
                    if ui.button(label).clicked() {
                        on(self, i, hit);
                        ui.close();
                    }
                }
            });
        }
    }

    fn hosts(&mut self, ui: &mut Ui) {
        {
            let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
            let r = Rect::from_min_max(row.min, pos2(row.right() - 108.0, row.bottom()));
            ui.painter().rect(r, 10, pal().field, Stroke::new(1.0, pal().field_border), StrokeKind::Inside);
            ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, ic::MAGNIFYING_GLASS, regular(17.0), pal().muted);
            let te = TextEdit::singleline(&mut self.search).hint_text(RichText::new(tr("Tìm máy chủ hoặc ssh user@host…", "Search hosts or ssh user@host…")).color(pal().muted)).frame(Frame::NONE).font(regular(15.0)).align(Align2::LEFT_CENTER);
            let resp = ui.put(Rect::from_min_max(r.min + vec2(42.0, 0.0), r.max - vec2(12.0, 0.0)), te);
            let br = Rect::from_min_max(pos2(row.right() - 100.0, row.top()), row.max);
            let b = ui.interact(br, Id::unique("quick_connect"), Sense::click());
            ui.painter().rect_filled(br, 10, if b.hovered() { pal().accent_hover } else { pal().accent });
            ui.painter().text(br.center(), Align2::CENTER_CENTER, tr("Kết nối", "Connect"), regular(14.0), pal().on_accent);
            if b.clicked() || resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.quick();
            }
        }
        ui.add_space(16.0);
        if button(ui, &format!("{}  {}", ic::PLUS, tr("Thêm máy chủ", "New host")), Kind::Ghost).clicked() {
            self.open_host(None);
        }
        ui.add_space(22.0);
        ui.label(RichText::new(tr("Máy chủ", "Hosts")).font(semibold(15.0)));
        ui.add_space(10.0);
        let live = |n: &str| self.tabs.iter().any(|s| s.name == n && s.state() == State::Ready);
        let items: Vec<_> = self.filtered().iter().map(|h| (h.name.clone(), format!("{}@{}{}", h.user, h.host, if h.port == 22 { String::new() } else { format!(":{}", h.port) }), ic::HARD_DRIVES, live(&h.name))).collect();
        if items.is_empty() {
            ui.label(RichText::new(if self.vault.hosts.is_empty() { tr("Chưa có máy chủ", "No hosts yet") } else { tr("Không tìm thấy", "No results") }).color(pal().muted));
            return;
        }
        let names: Vec<String> = items.iter().map(|x| x.0.clone()).collect();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.cards(ui, items, true, |app, i, hit| {
                let name = names[i].clone();
                match hit {
                    CardHit::Open => app.connect(&name),
                    CardHit::Files => {
                        let n = app.tabs.len();
                        app.connect(&name);
                        if app.tabs.len() > n {
                            app.toggle_files(n);
                        }
                    }
                    CardHit::Edit => app.open_host(app.vault.hosts.iter().find(|h| h.name == name).cloned()),
                    CardHit::Delete => app.confirm = Some(del_host(name)),
                }
            })
        });
    }

    fn keys(&mut self, ui: &mut Ui) {
        if button(ui, &format!("{}  {}", ic::PLUS, tr("Thêm khoá", "New key")), Kind::Ghost).clicked() {
            self.open_key(None);
        }
        ui.add_space(22.0);
        ui.label(RichText::new(tr("Khoá SSH", "Keys")).font(semibold(15.0)));
        ui.add_space(10.0);
        if self.vault.keys.is_empty() {
            ui.label(RichText::new(tr("Chưa có khoá", "No keys yet")).color(pal().muted));
            return;
        }
        let used = |n: &str| self.vault.hosts.iter().filter(|h| h.key == n).count();
        let items: Vec<_> = self.vault.keys.iter().map(|k| (k.name.clone(), format!("{} · {} {}", kind(&k.public_key), used(&k.name), tr("máy chủ", "hosts")), ic::KEY, false)).collect();
        let names: Vec<String> = items.iter().map(|x| x.0.clone()).collect();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            self.cards(ui, items, false, |app, i, hit| {
                let name = names[i].clone();
                match hit {
                    CardHit::Delete => app.confirm = Some(del_key(&name)),
                    _ => app.open_key(app.vault.keys.iter().find(|k| k.name == name).cloned()),
                }
            })
        });
    }

    fn history(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui::field_w(ui, &mut self.log_q, tr("Tìm máy chủ, khoá, thao tác…", "Search hosts, keys, actions…"), false, (ui.available_width() - 150.0).max(120.0));
            ui.add_space(8.0);
            if button(ui, &format!("{}  {}", ic::TRASH, tr("Xoá nhật ký", "Clear")), Kind::Ghost).clicked() && !self.log.is_empty() {
                self.confirm = Some(Confirm::new(tr("Xoá nhật ký?", "Clear history?"), tr("Xoá toàn bộ lịch sử trên máy này.", "Removes all history on this device."), tr("Xoá", "Delete"), Act::ClearLog));
            }
        });
        ui.add_space(18.0);
        let q = ui::fold(&self.log_q);
        let rows: Vec<&log::Entry> = self.log.iter().rev().filter(|e| q.is_empty() || [&e.at, &e.what, &e.on].iter().any(|s| ui::fold(s).contains(&q))).collect();
        if rows.is_empty() {
            ui.label(RichText::new(if self.log.is_empty() { tr("Chưa có hoạt động", "No activity yet") } else { tr("Không tìm thấy", "No results") }).color(pal().muted));
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, 40.0, rows.len(), |ui, range| {
            for e in &rows[range] {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
                let (p, y) = (ui.painter(), r.center().y);
                p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, pal().border));
                p.text(pos2(r.left(), y), Align2::LEFT_CENTER, &e.at, FontId::monospace(12.0), pal().muted);
                p.circle_filled(pos2(r.left() + 164.0, y), 3.5, if e.bad { pal().danger } else { pal().ok });
                let f = medium(13.5);
                let w = p.text(pos2(r.left() + 180.0, y), Align2::LEFT_CENTER, &e.what, f, pal().text).width();
                let x = r.left() + 196.0 + w;
                p.text(pos2(x, y), Align2::LEFT_CENTER, fit(p, &e.on, &regular(13.5), r.right() - x), regular(13.5), pal().text_soft);
            }
        });
    }

    fn settings(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let w = ui.available_width().min(580.0);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - w) / 2.0);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    if let Some(mail) = self.email.clone() {
                        ui.label(RichText::new(tr("Tài khoản", "Account")).font(semibold(16.0)));
                        ui.add_space(8.0);
                        ui.label(RichText::new(format!("{mail} · {}", vault::api().trim_start_matches("https://"))).color(pal().text_soft));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let mut c = None;
                            if button(ui, &format!("{}  {}", ic::DESKTOP, tr("Chỉ lưu trên máy này", "Keep on this device only")), Kind::Ghost).clicked() {
                                c = Some(Confirm::new(tr("Ngừng đồng bộ trên máy này?", "Stop syncing this device?"), tr("Giữ nguyên máy chủ và khoá trên máy này. Vault trên server vẫn còn.", "Hosts and keys stay on this device. The server vault stays."), tr("Ngừng đồng bộ", "Stop syncing"), Act::Local));
                            }
                            if button(ui, &format!("{}  {}", ic::SIGN_OUT, tr("Đăng xuất", "Sign out")), Kind::Ghost).clicked() {
                                c = Some(Confirm::new(tr("Đăng xuất?", "Sign out?"), tr("Máy này quên vault. Vault trên đám mây vẫn còn.", "This device forgets the vault. The cloud vault stays."), tr("Đăng xuất", "Sign out"), Act::Logout));
                            }
                            if let Some(mut c) = c {
                                c.danger = false;
                                self.confirm = Some(c);
                            }
                        });
                    } else {
                        ui.label(RichText::new(tr("Đồng bộ nhiều máy qua server riêng", "Sync devices through your own server")).font(semibold(16.0)));
                        ui.add_space(12.0);
                        self.sync_form(ui, 360.0);
                    }
                    ui.add_space(28.0);
                    ui.label(RichText::new("Claude (MCP)").font(semibold(16.0)));
                    ui.add_space(8.0);
                    let mut on = self.mcp.is_some();
                    if ui::check(ui, &mut on, tr("Cho phép Claude điều khiển", "Allow Claude to control")).clicked() {
                        self.mcp_toggle(on);
                    }
                    if self.mcp.is_some() {
                        let copied = ui::key_area(ui, tr("Claude Code: chạy lệnh này trong terminal", "Claude Code: run this in a terminal"), &mut mcp::setup(false), "", 2)
                            | ui::key_area(ui, "Claude Desktop: claude_desktop_config.json", &mut mcp::setup(true), "", 10);
                        if copied {
                            self.toast(tr("Đã sao chép", "Copied"), false);
                        }
                    }
                    ui.add_space(28.0);
                    ui.label(RichText::new(tr("Giao diện", "Appearance")).font(semibold(16.0)));
                    ui.add_space(12.0);
                    self.themes(ui);
                    ui.add_space(20.0);
                    ui.label(RichText::new(tr("Biểu tượng", "App icon")).font(semibold(16.0)));
                    ui.add_space(12.0);
                    self.icons(ui);
                    ui.add_space(20.0);
                    ui.label(RichText::new(tr("Ngôn ngữ", "Language")).font(semibold(16.0)));
                    ui.add_space(12.0);
                    let mut l = theme::lang();
                    if ui.allocate_ui(vec2(320.0, 40.0), |ui| ui::pills(ui, &["Tiếng Việt", "English"], &mut l)).inner {
                        theme::set_lang(l);
                        theme::save_prefs(self.icon);
                    }
                    ui.add_space(24.0);
                });
            });
        });
    }

    fn themes(&mut self, ui: &mut Ui) {
        let (gap, cw, ch) = (12.0, 132.0, 96.0);
        let w = ui.available_width();
        let n = (((w + gap) / (cw + gap)) as usize).max(1);
        let (area, _) = ui.allocate_exact_size(vec2(w, PALS.len().div_ceil(n) as f32 * (ch + gap)), Sense::hover());
        for (i, t) in PALS.iter().enumerate() {
            let r = Rect::from_min_size(area.min + vec2((i % n) as f32 * (cw + gap), (i / n) as f32 * (ch + gap)), vec2(cw, ch));
            let resp = ui.interact(r, Id::unique(("theme", i)), Sense::click());
            let on = theme::theme() == i;
            let hv = hot(resp.hovered());
            let p = ui.painter();
            p.rect(r, 12, pal().surface.lerp_to_gamma(pal().hover, hv), Stroke::new(if on { 2.0 } else { 1.0 }, if on { pal().accent } else { pal().border.lerp_to_gamma(pal().outline, hv) }), StrokeKind::Inside);
            let pv = Rect::from_min_size(r.min, vec2(cw, 64.0)).shrink(8.0);
            p.rect(pv, 8, t.app_bg, Stroke::new(1.0, t.border), StrokeKind::Inside);
            p.rect_filled(Rect::from_min_size(pv.min + vec2(5.0, 5.0), vec2(28.0, pv.height() - 10.0)), 4, t.surface);
            p.rect_filled(Rect::from_min_size(pv.min + vec2(40.0, 9.0), vec2(pv.width() - 50.0, 5.0)), 3, t.muted.gamma_multiply(0.6));
            p.rect_filled(Rect::from_min_size(pv.min + vec2(40.0, 19.0), vec2(pv.width() - 70.0, 5.0)), 3, t.muted.gamma_multiply(0.35));
            p.rect_filled(Rect::from_min_size(pos2(pv.left() + 40.0, pv.bottom() - 16.0), vec2(34.0, 11.0)), 6, t.accent);
            p.text(pos2(r.left() + 12.0, r.bottom() - 17.0), Align2::LEFT_CENTER, tr(t.name, t.en), medium(13.0), pal().text);
            if on {
                let c = pos2(r.right() - 17.0, r.bottom() - 17.0);
                p.circle_filled(c, 8.0, pal().accent);
                p.text(c, Align2::CENTER_CENTER, ic::CHECK, regular(11.0), pal().on_accent);
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() && !on {
                theme::set_theme(&self.ctx, i);
                theme::save_prefs(self.icon);
            }
        }
    }

    fn icons(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(72.0, 72.0), Sense::hover());
            ui.painter().rect(r, 18, Color32::BLACK, Stroke::new(1.0, pal().border), StrokeKind::Inside);
            theme::icon_mark(ui, r.center(), 34.0, (self.icon > 0).then(|| hex(ICON_COLORS[self.icon])));
            ui.add_space(20.0);
            for (i, &rgb) in ICON_COLORS.iter().enumerate() {
                let (sr, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
                let on = self.icon == i;
                let hv = hot(resp.hovered() || on);
                let p = ui.painter();
                p.circle_stroke(sr.center(), 17.0, Stroke::new(2.0, (if on { pal().text } else { pal().outline }).gamma_multiply(hv)));
                p.circle(sr.center(), 12.0, hex(rgb), Stroke::new(1.0, Color32::from_white_alpha(30)));
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() && !on {
                    self.icon = i;
                    theme::save_prefs(i);
                    let ctx = self.ctx.clone();
                    self.job(move || {
                        ctx.send_viewport_cmd(ViewportCommand::Icon(Some(Arc::new(icon::window(rgb)))));
                        icon::apply(rgb)?;
                        Ok(Done::Msg(tr("Đã đổi biểu tượng", "Icon changed")))
                    });
                }
                ui.add_space(2.0);
            }
        });
    }

    fn side_panel(&mut self, ui: &mut Ui, r: Rect) {
        ui.painter().add(epaint::Shadow { offset: [-6, 0], blur: 24, spread: 0, color: Color32::from_black_alpha(90) }.as_shape(r, 0));
        ui.painter().rect_filled(r, 0, pal().surface);
        ui.painter().vline(r.left() + 0.5, r.y_range(), Stroke::new(1.0, pal().border));
        let mut ui = ui.new_child(UiBuilder::new().max_rect(r.shrink2(vec2(24.0, 20.0))).layout(Layout::top_down(Align::Min)));
        let title = match &self.panel {
            Some(Panel::Host { old: Some(_), .. }) => tr("Sửa máy chủ", "Edit host").to_string(),
            Some(Panel::Host { .. }) => tr("Thêm máy chủ", "New host").into(),
            Some(Panel::Key { old: Some(k), .. }) => k.name.clone(),
            Some(Panel::Key { .. }) => tr("Thêm khoá", "New key").into(),
            None => return,
        };
        let mut closed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(semibold(18.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| closed = ui::icon_button(ui, ic::X, 30.0).clicked());
        });
        if closed || ui.input(|i| i.key_pressed(Key::Escape)) && self.confirm.is_none() {
            self.panel = None;
            return;
        }
        ui.add_space(6.0);
        let keys: Vec<String> = self.vault.keys.iter().map(|k| k.name.clone()).collect();
        let hosts: Vec<String> = self.vault.hosts.iter().map(|h| h.name.clone()).collect();
        let mut act: Option<Box<dyn FnOnce(&mut App)>> = None;
        match self.panel.as_mut().unwrap() {
            Panel::Host { old, h, port, auth } => {
                label(&mut ui, tr("Tên", "Name"));
                field(&mut ui, &mut h.name, tr("vd: vps-sg", "e.g. vps-sg"), false);
                label(&mut ui, tr("Địa chỉ", "Address"));
                field(&mut ui, &mut h.host, tr("IP hoặc domain", "IP or domain"), false);
                ui.columns(2, |c| {
                    label(&mut c[0], tr("Cổng", "Port"));
                    field(&mut c[0], port, "22", false);
                    label(&mut c[1], tr("Người dùng", "User"));
                    field(&mut c[1], &mut h.user, "root", false);
                });
                label(&mut ui, tr("Đăng nhập bằng", "Sign in with"));
                ui::pills(&mut ui, &[tr("Mật khẩu", "Password"), tr("Khoá SSH", "SSH key")], auth);
                if *auth == 0 {
                    label(&mut ui, tr("Mật khẩu", "Password"));
                    field(&mut ui, &mut h.password, "", true);
                } else {
                    label(&mut ui, tr("Khoá", "Key"));
                    let sel = keys.iter().position(|k| *k == h.key);
                    if let Some(i) = ui::select(&mut ui, Id::unique("hostkey"), &keys, sel, if keys.is_empty() { tr("Chưa có khoá", "No keys yet") } else { tr("Chọn khoá", "Choose key") }) {
                        h.key = keys[i].clone();
                    }
                }
                ui.add_space(14.0);
                ui::check(&mut ui, &mut h.tmux, tr("Giữ phiên khi thoát (tmux)", "Keep session on exit (tmux)"));
                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    if button(ui, tr("Lưu", "Save"), Kind::Primary).clicked() {
                        let mut h = h.clone();
                        let old = old.clone();
                        h.name = h.name.trim().into();
                        h.host = h.host.trim().into();
                        act = Some(match port.trim().parse::<u16>() {
                            _ if h.name.is_empty() || h.host.is_empty() => Box::new(|a| a.toast(tr("Thiếu tên hoặc địa chỉ", "Name or address missing"), true)),
                            Err(_) => Box::new(|a| a.toast(tr("Port sai", "Invalid port"), true)),
                            _ if *auth == 1 && h.key.is_empty() => Box::new(|a| a.toast(tr("Chưa chọn khoá", "No key selected"), true)),
                            Ok(p) => {
                                h.port = p;
                                if *auth == 0 {
                                    h.key.clear()
                                } else {
                                    h.password.clear()
                                }
                                Box::new(move |a| {
                                    a.panel = None;
                                    a.edit(tr("Đã lưu máy chủ", "Host saved"), h.name.clone(), move |v| {
                                        match v.hosts.iter().position(|x| Some(&x.name) == old.as_ref() || x.name == h.name) {
                                            Some(i) => v.hosts[i] = h,
                                            None => v.hosts.push(h),
                                        }
                                        Ok(())
                                    })
                                })
                            }
                        });
                    }
                    if let Some(o) = old.clone() {
                        if button(ui, tr("Kết nối", "Connect"), Kind::Ghost).clicked() {
                            let o = o.clone();
                            act = Some(Box::new(move |a| a.connect(&o)));
                        }
                        if button(ui, tr("Xoá", "Delete"), Kind::Ghost).clicked() {
                            act = Some(Box::new(move |a| a.confirm = Some(del_host(o))));
                        }
                    }
                });
            }
            Panel::Key { old, k, target } => {
                ScrollArea::vertical().id_salt("keyform").show(&mut ui, |ui| {
                    if old.is_none() {
                        label(ui, tr("Tên khoá", "Key name"));
                        field(ui, &mut k.name, tr("vd: laptop", "e.g. laptop"), false);
                    }
                    let copied = ui::key_area(ui, tr("Khoá công khai", "Public key"), &mut k.public_key, tr("Để trống thì tự tính từ khoá riêng", "Leave empty to derive it from the private key"), 4)
                        | ui::key_area(ui, tr("Khoá riêng (không gửi cho ai)", "Private key (never share it)"), &mut k.private_key, "-----BEGIN OPENSSH PRIVATE KEY-----", 10);
                    if copied {
                        act = Some(Box::new(|a| a.toast(tr("Đã sao chép", "Copied"), false)));
                    }
                    ui.add_space(8.0);
                    let blank = k.public_key.trim().is_empty() && k.private_key.trim().is_empty();
                    let mut path = ui.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()).filter(|p| p.is_file()));
                    ui.horizontal(|ui| {
                        let gen_new = old.is_none() && blank;
                        if button(ui, if gen_new { tr("Tạo khoá ED25519", "Generate ED25519 key") } else { tr("Lưu", "Save") }, Kind::Primary).clicked() {
                            let (o, k) = (old.clone(), k.clone());
                            act = Some(Box::new(move |a| a.save_key(o, k, gen_new)));
                        }
                        if button(ui, &format!("{}  {}", ic::FILE_ARROW_UP, tr("Chọn file khoá", "Choose key file")), Kind::Ghost).clicked() {
                            path = rfd::FileDialog::new().set_directory(std::env::home_dir().unwrap_or_default().join(".ssh")).pick_file();
                        }
                    });
                    if let Some(p) = path {
                        k.private_key = std::fs::read_to_string(&p).unwrap_or_default();
                        k.public_key.clear();
                        if k.name.is_empty() {
                            k.name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        }
                    }
                    let Some(name) = old.as_ref().map(|o| o.name.clone()) else { return };
                    label(ui, tr("Cài lên máy chủ", "Install on VPS"));
                    if let Some(i) = ui::select(ui, Id::unique("pushhost"), &hosts, *target, if hosts.is_empty() { tr("Chưa có máy chủ", "No hosts yet") } else { tr("Chọn máy chủ", "Choose host") }) {
                        *target = Some(i);
                    }
                    ui.add_space(10.0);
                    let tg = target.and_then(|i| hosts.get(i).cloned());
                    ui.horizontal(|ui| {
                        let n = name.clone();
                        if button(ui, tr("Cài khoá", "Install key"), Kind::Ghost).clicked() {
                            act = Some(Box::new(move |a| match tg {
                                Some(t) => a.push_key(n, t),
                                None => a.toast(tr("Chưa chọn máy chủ", "No host selected"), true),
                            }));
                        }
                        if button(ui, tr("Xoá khoá", "Delete key"), Kind::Ghost).clicked() {
                            act = Some(Box::new(move |a| a.confirm = Some(del_key(&name))));
                        }
                    });
                });
            }
        }
        if let Some(f) = act {
            f(self);
        }
    }

    fn open_key(&mut self, old: Option<vault::Key>) {
        self.panel = Some(Panel::Key { k: old.clone().unwrap_or_default(), old, target: None });
    }

    fn save_key(&mut self, old: Option<vault::Key>, k: vault::Key, gen_new: bool) {
        let name = k.name.trim();
        if name.is_empty() {
            return self.toast(tr("Chưa đặt tên khoá", "Key name is missing"), true);
        }
        if old.is_none() && self.vault.keys.iter().any(|x| x.name == name) {
            return self.toast(tr("Đã có khoá tên này", "A key with this name already exists"), true);
        }
        // chỉ đổi khoá riêng: tự tính lại
        let stale = old.is_some_and(|o| o.public_key == k.public_key && o.private_key != k.private_key);
        let made = if gen_new { vault::keygen(name) } else { vault::import_key(name, if stale { "" } else { &k.public_key }, &k.private_key) };
        match made {
            Ok(k) => {
                self.open_key(Some(k.clone()));
                self.edit(if gen_new { tr("Đã tạo khoá", "Key created") } else { tr("Đã lưu khoá", "Key saved") }, k.name.clone(), move |v| {
                    match v.keys.iter_mut().find(|x| x.name == k.name) {
                        Some(x) => *x = k,
                        None => v.keys.push(k),
                    }
                    Ok(())
                });
            }
            Err(e) => self.toast(format!("{e:#}"), true),
        }
    }

    fn push_key(&mut self, key: String, host: String) {
        let Some(h) = self.vault.hosts.iter().find(|h| h.name == host).cloned() else { return };
        let auth = self.vault.keys.iter().find(|k| !h.key.is_empty() && k.name == h.key).cloned();
        let Some(public) = self.vault.keys.iter().find(|k| k.name == key).map(|k| k.public_key.clone()) else { return };
        let rt = self.rt.handle().clone();
        self.toast(format!("{} {host}…", tr("Đang cài khoá lên", "Installing key on")), false);
        self.job(move || {
            let cmd = format!("mkdir -p ~/.ssh && chmod 700 ~/.ssh && touch ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && (grep -qxF '{public}' ~/.ssh/authorized_keys || echo '{public}' >> ~/.ssh/authorized_keys)");
            rt.block_on(ssh::exec(&h, auth.as_ref(), &cmd))?;
            let mut v = vault::load_fresh()?;
            v.hosts.iter_mut().filter(|x| x.name == host).for_each(|x| x.key = key.clone());
            vault::save(&v)?;
            Ok(Done::Vault(v, Some((tr("Đã cài khoá, máy chủ chuyển sang đăng nhập bằng khoá", "Key installed, host now signs in with it"), format!("{key} → {host}")))))
        });
    }

    fn terminal(&mut self, ui: &mut Ui, r: Rect, i: usize) {
        let s = &mut self.tabs[i];
        if s.show_files && let Some(f) = &mut s.files {
            let c = match f.show(ui, r, &s.name, self.confirm.is_some()) {
                Some(sftp::Ask::Overwrite(op, n)) => {
                    Confirm::new(tr("Ghi đè?", "Overwrite?"), format!("{n} {}", tr("đã có trên máy chủ.", "already exists on the host.")), tr("Ghi đè", "Overwrite"), Act::Sftp(s.key(), op))
                }
                Some(sftp::Ask::Delete(op, n, dir)) => {
                    let body = if dir { format!("{} {n}", tr("Xoá cả thư mục và mọi thứ bên trong, không lấy lại được. Gõ lại tên:", "Deletes the folder and everything in it, permanently. Type its name:")) } else { format!("{} {n} {}", tr("Xoá", "Delete"), tr("khỏi máy chủ, không lấy lại được.", "from the host, permanently.")) };
                    let c = Confirm::new(tr("Xoá trên máy chủ?", "Delete on host?"), body, tr("Xoá", "Delete"), Act::Sftp(s.key(), op));
                    if dir { c.typed(&n) } else { c }
                }
                None => return,
            };
            self.confirm = Some(c);
            return;
        }
        let s = &mut self.tabs[i];
        if s.state() == State::Ready
            && let Ok(t) = std::env::var("KICK_TEST_TYPE")
            && !std::mem::replace(&mut self.test_typed, true)
        {
            s.send(t.replace("\\n", "\r"));
        }
        s.show(ui, r);
        let state = s.state();
        let msg = match &state {
            State::Ready => return,
            State::Connecting => format!("{} {}…", tr("Đang kết nối", "Connecting to"), s.name),
            State::Lost(e, w) => format!("{} ({e}) · {} {w}s", tr("Mất kết nối", "Connection lost"), tr("nối lại sau", "retrying in")),
            State::Failed(e) if ssh::key_changed(e) => tr("Khoá máy chủ đã đổi, đã chặn kết nối", "Host key changed, connection blocked").into(),
            State::Failed(e) => format!("{}: {e}", tr("Không kết nối được", "Could not connect")),
            State::Closed => tr("Phiên đã kết thúc", "Session ended").into(),
        };
        let p = ui.painter();
        let f = medium(13.5);
        let g = p.layout_no_wrap(fit(p, &msg, &f, r.width() - 320.0), f, pal().text);
        let btns = if matches!(state, State::Connecting) { 0.0 } else { 120.0 };
        let br = Rect::from_center_size(pos2(r.center().x, r.top() + 34.0), vec2(g.size().x + 56.0 + btns, 48.0));
        p.rect(br, 10, pal().dialog, Stroke::new(1.0, pal().outline), StrokeKind::Inside);
        let dot = match state {
            State::Failed(_) => pal().danger,
            State::Closed => pal().muted,
            _ => pal().warn,
        };
        p.circle_filled(pos2(br.left() + 20.0, br.center().y), 4.0, dot);
        p.galley(pos2(br.left() + 34.0, br.center().y - g.size().y / 2.0), g, pal().text);
        if btns > 0.0 {
            let mut c = ui.new_child(UiBuilder::new().max_rect(br.shrink(4.0)).layout(Layout::right_to_left(Align::Center)));
            if let State::Failed(e) = &state && ssh::key_changed(e) {
                if button_w(&mut c, tr("Xem", "Review"), Kind::Primary, 100.0).clicked() {
                    let s = &self.tabs[i];
                    let print = e.split_once('(').map_or("", |x| x.1).trim_end_matches(')');
                    let body = format!("{} {}\n{print}\n\n{}", s.name, tr("đưa ra khoá khác lần trước:", "presented a different key:"), tr("Vừa cài lại máy chủ thì đây là chuyện bình thường. Nếu không, có thể là máy chủ giả để lấy mật khẩu.", "This is normal if you just reinstalled the host. Otherwise it may be an impostor trying to get your password."));
                    self.confirm = Some(Confirm::new(tr("Tin khoá mới?", "Trust the new key?"), body, tr("Tin khoá mới", "Trust new key"), Act::Trust(s.key(), s.at.0.clone(), s.at.1)));
                }
                return;
            }
            if button_w(&mut c, if matches!(state, State::Lost(..)) { tr("Nối lại", "Reconnect") } else { tr("Thử lại", "Retry") }, Kind::Primary, 100.0).clicked() {
                self.tabs[i].retry();
            }
        }
    }
}

fn del_key(name: &str) -> Confirm<Act> {
    let body = format!("{} {name} {}", tr("Máy chủ đang dùng", "Hosts using"), tr("sẽ không vào được nữa. Gõ lại tên khoá để xoá.", "will lose access. Type the key name to delete."));
    Confirm::new(tr("Xoá khoá?", "Delete key?"), body, tr("Xoá khoá", "Delete key"), Act::DelKey(name.into())).typed(name)
}

fn del_host(name: String) -> Confirm<Act> {
    let body = format!("{} {name} {}", tr("Xoá", "Remove"), tr("khỏi vault trên mọi máy.", "from the vault on every device."));
    Confirm::new(tr("Xoá máy chủ?", "Delete host?"), body, tr("Xoá", "Delete"), Act::DelHost(name))
}

fn kind(public: &str) -> String {
    public.split_whitespace().next().unwrap_or("").trim_start_matches("ssh-").to_uppercase()
}

impl eframe::App for App {
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.end_all();
    }

    // chạy cả khi cửa sổ thu nhỏ
    fn logic(&mut self, _: &Context, _: &mut eframe::Frame) {
        self.poll();
        self.mcp_tick();
        self.track();
    }

    fn ui(&mut self, root: &mut Ui, _: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        let screen = root.max_rect();
        root.painter().rect_filled(screen, 0, pal().app_bg);
        let title = Rect::from_min_size(screen.min, vec2(screen.width(), TITLE_H));
        let body = Rect::from_min_max(pos2(screen.left(), title.bottom()), screen.max);

        let focused = ctx.input(|i| i.focused);
        if focused && !self.was_focused {
            self.tabs.iter().filter(|s| matches!(s.state(), State::Lost(..))).for_each(Session::retry);
        }
        self.was_focused = focused;
        if self.stage == Stage::Main && ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Tab)) {
            self.active = match self.active {
                None if !self.tabs.is_empty() => Some(0),
                Some(a) if a + 1 < self.tabs.len() => Some(a + 1),
                _ => None,
            };
            if let Some(a) = self.active {
                self.tabs[a].focus(&ctx);
            }
        }

        if self.stage != Stage::Main {
            self.login(root, body);
        } else if let Some(i) = self.active {
            root.painter().rect_filled(body, 0, pal().app_bg);
            self.terminal(root, body, i);
        } else {
            let nav = Rect::from_min_size(body.min, vec2(NAV_W, body.height()));
            let panel = self.panel.is_some().then(|| Rect::from_min_max(pos2(body.right() - PANEL_W, body.top()), body.max));
            let page = Rect::from_min_max(pos2(nav.right(), body.top()), pos2(panel.map_or(body.right(), |p| p.left()), body.bottom()));
            root.painter().rect_filled(page, 0, pal().workspace);
            self.nav(root, nav);
            let mut ui = root.new_child(UiBuilder::new().max_rect(page.shrink2(vec2(28.0, 24.0))).layout(Layout::top_down(Align::Min)));
            match self.page {
                Page::Hosts => self.hosts(&mut ui),
                Page::Keys => self.keys(&mut ui),
                Page::Log => self.history(&mut ui),
                Page::Settings => self.settings(&mut ui),
            }
            if let Some(pr) = panel {
                self.side_panel(root, pr);
            }
        }
        self.title_bar(root, title);

        if let Some(c) = &mut self.confirm
            && let Some(ok) = c.show(&ctx)
        {
            let c = self.confirm.take().unwrap();
            if ok {
                self.run(c.then);
            }
        }
        if let Some((msg, err, at)) = &self.toast {
            let left = Duration::from_millis(3500).saturating_sub(at.elapsed());
            if left.is_zero() {
                self.toast = None;
            } else {
                ctx.request_repaint_after(left);
                let p = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("toast")));
                let g = p.layout(msg.clone(), medium(13.5), pal().text, 520.0);
                let tr = Rect::from_center_size(pos2(screen.center().x, screen.bottom() - 48.0), g.size() + vec2(60.0, 24.0));
                p.add(epaint::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(110) }.as_shape(tr, 10));
                p.rect(tr, 10, pal().dialog, Stroke::new(1.0, if *err { pal().danger } else { pal().outline }), StrokeKind::Inside);
                p.text(pos2(tr.left() + 22.0, tr.center().y), Align2::CENTER_CENTER, if *err { ic::WARNING_CIRCLE } else { ic::CHECK_CIRCLE }, regular(16.0), if *err { pal().danger } else { pal().ok });
                p.galley(pos2(tr.left() + 40.0, tr.top() + 12.0), g, pal().text);
            }
        }
    }
}

fn main() -> eframe::Result {
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        theme::set_lang(theme::prefs().2);
        mcp::run();
        return Ok(());
    }
    let vp = ViewportBuilder::default()
        .with_title("KICK Terminal")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([820.0, 520.0])
        .with_drag_and_drop(true)
        .with_icon(match theme::prefs().1 {
            0 => eframe::icon_data::from_png_bytes(include_bytes!("../../assets/terminal-1024.png")).unwrap_or_default(),
            i => icon::window(ICON_COLORS[i]),
        });
    let vp = if std::env::var_os("KICK_TEST_OFFSCREEN").is_some() { vp.with_position([-6000.0, 40.0]).with_active(false) } else { vp };
    eframe::run_native("KICK Terminal", eframe::NativeOptions { viewport: vp, ..Default::default() }, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
