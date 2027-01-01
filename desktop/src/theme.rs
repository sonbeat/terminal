use eframe::egui::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};

pub const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

pub const SCRIM: Color32 = Color32::from_black_alpha(140);
pub const ICON_COLORS: [u32; 8] = [0xffffff, 0x7c6dff, 0x4c8dff, 0x3ecf8e, 0xffd23f, 0xff8a3d, 0xff5c9a, 0xe5484d];

pub struct Pal {
    pub name: &'static str,
    pub en: &'static str,
    pub mono: bool,
    pub app_bg: Color32,
    pub workspace: Color32,
    pub surface: Color32,
    pub dialog: Color32,
    pub hover: Color32,
    pub field: Color32,
    pub field_border: Color32,
    pub border: Color32,
    pub outline: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub accent_bg: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub danger_hover: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub text: Color32,
    pub text_soft: Color32,
    pub muted: Color32,
}

// Nền tối KICK DAW, chỉ đổi màu nhấn
fn dark(name: &'static str, en: &'static str, accent: u32) -> Pal {
    let a = hex(accent);
    Pal {
        name,
        en,
        mono: false,
        app_bg: hex(0x131313),
        workspace: hex(0x161616),
        surface: hex(0x1d1d1d),
        dialog: hex(0x171717),
        hover: hex(0x232323),
        field: hex(0x272727),
        field_border: hex(0x404040),
        border: hex(0x2b2b2b),
        outline: hex(0x3a3a3a),
        accent: a,
        accent_hover: a.lerp_to_gamma(Color32::WHITE, 0.14),
        accent_soft: a.lerp_to_gamma(Color32::WHITE, 0.45),
        accent_bg: a.lerp_to_gamma(hex(0x161616), 0.8),
        on_accent: Color32::BLACK,
        danger: hex(0xe5484d),
        danger_hover: hex(0xf0595e),
        ok: hex(0x59d685),
        warn: hex(0xf0c674),
        text: hex(0xfefefe),
        text_soft: hex(0xb4b4b4),
        muted: hex(0x919191),
    }
}

fn mono() -> Pal {
    Pal {
        mono: true,
        accent_hover: hex(0xd9d9d9),
        accent_soft: Color32::WHITE,
        accent_bg: hex(0x2a2a2a),
        ok: Color32::WHITE,
        warn: hex(0x8a8a8a),
        ..dark("Đen trắng", "Mono", 0xffffff)
    }
}

pub static PALS: LazyLock<Vec<Pal>> = LazyLock::new(|| vec![dark("KICK", "KICK", 0x7c6dff), mono(), dark("Xanh dương", "Blue", 0x4c8dff), dark("Xanh lá", "Green", 0x3ecf8e), dark("Cam", "Orange", 0xff8a3d), dark("Hồng", "Pink", 0xff5c9a)]);
static THEME: AtomicUsize = AtomicUsize::new(0);
pub use kick::{lang, set_lang, tr};

pub fn pal() -> &'static Pal {
    &PALS[THEME.load(Relaxed).min(PALS.len() - 1)]
}

pub fn theme() -> usize {
    THEME.load(Relaxed)
}

/// (theme, icon, lang) lưu ở ~/.kick/look
pub fn prefs() -> (usize, usize, usize) {
    let s = std::fs::read_to_string(kick::vault::dir().join("look")).unwrap_or_default();
    let mut it = s.split_whitespace().map(|x| x.parse().unwrap_or(0));
    (it.next().unwrap_or(0).min(PALS.len() - 1), it.next().unwrap_or(0).min(ICON_COLORS.len() - 1), it.next().unwrap_or(0).min(1))
}

pub fn save_prefs(icon: usize) {
    std::fs::write(kick::vault::dir().join("look"), format!("{} {icon} {}", theme(), lang())).ok();
}

pub fn set_theme(ctx: &Context, i: usize) {
    THEME.store(i, Relaxed);
    let c = pal();
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        *v = Visuals::dark();
        v.panel_fill = c.app_bg;
        v.window_fill = c.surface;
        v.window_stroke = Stroke::new(1.0, c.outline);
        v.extreme_bg_color = c.field;
        v.override_text_color = Some(c.text);
        v.selection.bg_fill = c.accent.gamma_multiply(0.5);
        v.text_cursor.stroke.color = c.accent;
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.hovered.weak_bg_fill = c.hover;
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        v.widgets.open.weak_bg_fill = c.hover;
        v.widgets.active.weak_bg_fill = c.outline;
    });
    ctx.request_repaint();
}

pub fn install(ctx: &Context, theme: usize) {
    let mut f = FontDefinitions::default();
    let fonts: [(&str, &'static [u8]); 5] = [
        ("regular", include_bytes!("../assets/GoogleSansFlex-Regular.ttf")),
        ("medium", include_bytes!("../assets/GoogleSansFlex-Medium.ttf")),
        ("semibold", include_bytes!("../assets/GoogleSansFlex-SemiBold.ttf")),
        ("mono", include_bytes!("../assets/JetBrainsMono-Regular.ttf")),
        ("mono-bold", include_bytes!("../assets/JetBrainsMono-Bold.ttf")),
    ];
    for (name, bytes) in fonts {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    }
    let default = f.families[&FontFamily::Proportional].clone();
    // Ký tự lạ (braille, ⏺, ✻...) lấy từ font hệ thống
    let mut extra = vec![];
    for path in ["C:/Windows/Fonts/seguisym.ttf", "C:/Windows/Fonts/seguiemj.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/TTF/DejaVuSans.ttf"] {
        if let Ok(b) = std::fs::read(path) {
            f.font_data.insert(path.into(), Arc::new(FontData::from_owned(b)));
            extra.push(path.to_string());
        }
    }
    egui_phosphor::add_to_fonts(&mut f, egui_phosphor::Variant::Regular);
    egui_phosphor::add_font_bytes_as_family(&mut f, "phosphor-fill", egui_phosphor::Variant::Fill.font_bytes());
    let chain = |first: &str| [vec![first.to_string(), "phosphor".into()], default.clone(), extra.clone()].concat();
    for name in ["regular", "medium", "semibold", "mono-bold"] {
        let fam = if name == "regular" { FontFamily::Proportional } else { FontFamily::Name(name.into()) };
        f.families.insert(fam, chain(name));
    }
    f.families.insert(FontFamily::Monospace, chain("mono"));
    ctx.set_fonts(f);
    egui_extras::install_image_loaders(ctx);

    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, regular(14.0));
        s.text_styles.insert(TextStyle::Button, regular(14.0));
        s.text_styles.insert(TextStyle::Small, regular(12.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
        s.spacing.button_padding = vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.menu_margin = Margin::same(6);
    });
    set_theme(ctx, theme);
}

/// Logo chữ KICK, cao `h`
pub fn logo(ui: &Ui, center: Pos2, h: f32, color: Color32) {
    let r = Rect::from_center_size(center, vec2(h * 1320.0 / 582.0, h));
    Image::new(include_image!("../../assets/kick-w.svg")).tint(color).fit_to_exact_size(r.size()).paint_at(ui, r);
}

/// Dấu >_ trên icon app, cao `h`; không có `color` thì giữ màu gốc (trắng + con trỏ tím)
pub fn icon_mark(ui: &Ui, center: Pos2, h: f32, color: Option<Color32>) {
    let img = match color {
        Some(c) => Image::new(include_image!("../../assets/terminal-mark-w.svg")).tint(c),
        None => Image::new(include_image!("../../assets/terminal-mark.svg")),
    };
    let r = Rect::from_center_size(center, vec2(h * 540.0 / 582.0, h));
    img.fit_to_exact_size(r.size()).paint_at(ui, r);
}

/// Hover/chọn: 0 hoặc 1
pub fn hot(on: bool) -> f32 {
    on as u8 as f32
}

pub fn regular(s: f32) -> FontId {
    FontId::proportional(s)
}

pub fn filled(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("phosphor-fill".into()))
}

pub fn medium(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("medium".into()))
}

pub fn semibold(s: f32) -> FontId {
    FontId::new(s, FontFamily::Name("semibold".into()))
}

/// `text` cắt "…" cho vừa `max_w`
pub fn fit(p: &Painter, text: &str, font: &FontId, max_w: f32) -> String {
    let width = |s: &str| p.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x;
    if width(text) <= max_w {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let s = format!("{}…", chars.iter().collect::<String>().trim_end());
        if width(&s) <= max_w {
            return s;
        }
    }
    "…".into()
}
