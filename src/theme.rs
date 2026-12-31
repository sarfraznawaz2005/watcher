use crate::settings::Theme;
use crate::syntax::Class;
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, ThemePreference, Visuals};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub select: Color32,
    pub border: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub add: Color32,
    pub add_bg: Color32,
    pub add_word: Color32,
    pub del: Color32,
    pub del_bg: Color32,
    pub del_word: Color32,
    pub warn: Color32,
    pub find: Color32,
    comment: Color32,
    string: Color32,
    num: Color32,
    keyword: Color32,
    ty: Color32,
    func: Color32,
}

const fn c(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const DARK: Palette = Palette {
    bg: c(0x13151a),
    panel: c(0x191c22),
    raised: c(0x242932),
    hover: c(0x20242c),
    select: c(0x26354d),
    border: c(0x2a2f39),
    text: c(0xd8dce4),
    dim: c(0x98a1b0),
    faint: c(0x687182),
    accent: c(0x6aa5ff),
    add: c(0x56c98d),
    add_bg: c(0x15291f),
    add_word: c(0x23583b),
    del: c(0xf4837f),
    del_bg: c(0x2e1a1d),
    del_word: c(0x6c2b32),
    warn: c(0xe5b567),
    find: c(0x6b5a1c),
    comment: c(0x7c8696),
    string: c(0xa5cf8c),
    num: c(0xe2a878),
    keyword: c(0xc79bf0),
    ty: c(0x7cc7e8),
    func: c(0x82b1ff),
};

const LIGHT: Palette = Palette {
    bg: c(0xffffff),
    panel: c(0xf6f7f9),
    raised: c(0xe9ecf1),
    hover: c(0xedf0f4),
    select: c(0xd9e7fd),
    border: c(0xdde1e7),
    text: c(0x1f2430),
    dim: c(0x5a6475),
    faint: c(0x7d8797),
    accent: c(0x1f6feb),
    add: c(0x1a7f4b),
    add_bg: c(0xe4f6ea),
    add_word: c(0xa9e5be),
    del: c(0xc93c37),
    del_bg: c(0xfdeaea),
    del_word: c(0xf7bcbd),
    warn: c(0x9a6700),
    find: c(0xffe58a),
    comment: c(0x6e7781),
    string: c(0x2c6e2f),
    num: c(0xa04a00),
    keyword: c(0x8236c2),
    ty: c(0x0b6a8f),
    func: c(0x2457c5),
};

impl Palette {
    pub fn of(ctx: &egui::Context) -> Palette {
        if ctx.theme() == egui::Theme::Dark { DARK } else { LIGHT }
    }

    pub fn class(&self, c: Class) -> Color32 {
        match c {
            Class::Plain => self.text,
            Class::Comment => self.comment,
            Class::Str => self.string,
            Class::Num => self.num,
            Class::Keyword => self.keyword,
            Class::Type => self.ty,
            Class::Func => self.func,
        }
    }
}

pub fn apply_preference(ctx: &egui::Context, t: Theme) {
    ctx.set_theme(match t {
        Theme::System => ThemePreference::System,
        Theme::Dark => ThemePreference::Dark,
        Theme::Light => ThemePreference::Light,
    });
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn icon(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// Maps a system font into memory. Pages are shared with other programs and
/// only loaded when touched, so even large CJK fonts cost next to nothing.
fn map_font(file: &str) -> Option<&'static [u8]> {
    let dir = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
    let f = std::fs::File::open(std::path::Path::new(&dir).join("Fonts").join(file)).ok()?;
    // SAFETY: Windows keeps installed fonts locked against modification.
    let map = unsafe { memmap2::Mmap::map(&f) }.ok()?;
    Some(&**Box::leak(Box::new(map)))
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    let mut add = |name: &str, files: &[&str]| -> bool {
        match files.iter().find_map(|f| map_font(f)) {
            Some(d) => {
                fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(d)));
                true
            }
            None => false,
        }
    };
    add("ui", &["segoeui.ttf", "tahoma.ttf", "arial.ttf"]);
    add("semibold", &["seguisb.ttf", "segoeuib.ttf", "tahomabd.ttf", "arialbd.ttf"]);
    add("mono", &["CascadiaMono.ttf", "consola.ttf", "cour.ttf"]);
    add("icons", &["SegoeIcons.ttf", "segmdl2.ttf"]);
    let fallback: Vec<String> = [("symbols", "seguisym.ttf"), ("emoji", "seguiemj.ttf"), ("cjk", "msyh.ttc"), ("jp", "YuGothR.ttc"), ("kr", "malgun.ttf"), ("indic", "Nirmala.ttc")]
        .iter()
        .filter(|(n, f)| add(n, &[f]))
        .map(|(n, _)| n.to_string())
        .collect();
    let mut family = |f: FontFamily, first: &[&str]| {
        let have: Vec<String> = first.iter().map(|s| s.to_string()).filter(|s| fonts.font_data.contains_key(s)).chain(fallback.iter().cloned()).collect();
        fonts.families.insert(f, have);
    };
    family(FontFamily::Proportional, &["ui"]);
    family(FontFamily::Monospace, &["mono", "ui"]);
    family(FontFamily::Name("bold".into()), &["semibold", "ui"]);
    family(FontFamily::Name("icons".into()), &["icons"]);
    ctx.set_fonts(fonts);

    for (theme, p, base) in [(egui::Theme::Dark, DARK, Visuals::dark()), (egui::Theme::Light, LIGHT, Visuals::light())] {
        ctx.style_mut_of(theme, |s| {
            let mut v = base.clone();
            v.panel_fill = p.panel;
            v.window_fill = p.panel;
            v.window_stroke = Stroke::new(1.0, p.border);
            v.window_corner_radius = CornerRadius::same(10);
            v.menu_corner_radius = CornerRadius::same(8);
            v.extreme_bg_color = p.bg;
            v.hyperlink_color = p.accent;
            v.selection.bg_fill = p.accent.gamma_multiply(0.35);
            v.selection.stroke = Stroke::new(1.0, p.accent);
            let r = CornerRadius::same(6);
            for (w, fill, stroke) in [
                (&mut v.widgets.noninteractive, p.panel, p.border),
                (&mut v.widgets.inactive, p.raised, Color32::TRANSPARENT),
                (&mut v.widgets.hovered, p.hover, p.border),
                (&mut v.widgets.active, p.select, p.accent),
                (&mut v.widgets.open, p.raised, p.border),
            ] {
                w.bg_fill = fill;
                w.weak_bg_fill = fill;
                w.bg_stroke = Stroke::new(1.0, stroke);
                w.fg_stroke = Stroke::new(1.0, p.text);
                w.corner_radius = r;
                w.expansion = 0.0;
            }
            s.visuals = v;
            s.spacing.button_padding = egui::vec2(9.0, 4.0);
            s.spacing.item_spacing = egui::vec2(6.0, 6.0);
            s.spacing.interact_size.y = 26.0;
            s.spacing.menu_margin = Margin::same(6);
            s.spacing.scroll.bar_width = 8.0;
            s.interaction.selectable_labels = false;
            s.interaction.tooltip_delay = 0.5;
            let f = |x: f32| FontId::new(x, FontFamily::Proportional);
            s.text_styles = [
                (TextStyle::Small, f(11.5)),
                (TextStyle::Body, f(13.5)),
                (TextStyle::Button, f(13.5)),
                (TextStyle::Heading, bold(19.0)),
                (TextStyle::Monospace, FontId::monospace(13.0)),
            ]
            .into();
        });
    }
}
