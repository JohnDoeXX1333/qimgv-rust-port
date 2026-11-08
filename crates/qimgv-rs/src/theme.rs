//! Application CSS from `theme.conf` `[Colors]` (`Settings::readTheme`, used when
//! `useSystemColorScheme` is off): window and fullscreen background, overlays, text,
//! accent and folder view colors. Layout rules are fixed; only colors come from the theme.

use gtk4 as gtk;
use gtk::gdk;

use qimgv_config::Theme;

/// `#rrggbb` checked, so a malformed theme value cannot break the stylesheet.
fn color(value: &str, fallback: &str) -> String {
    let ok = value.len() == 7
        && value.starts_with('#')
        && value[1..].chars().all(|c| c.is_ascii_hexdigit());
    if ok { value.to_owned() } else { fallback.to_owned() }
}

pub fn css(theme: &Theme, use_system: bool) -> String {
    let (bg, bg_full, text, overlay, overlay_text, accent, folder, topbar, widget, border) = if use_system {
        ("#1a1a1a".into(), "#1a1a1a".into(), "#b6b6b6".into(), "#1a1a1a".into(), "#d2d2d2".into(),
         "#8c9b81".into(), "#242424".into(), "#383838".into(), "#252525".into(), "#2c2c2c".into())
    } else {
        (
            color(&theme.background, "#1a1a1a"),
            color(&theme.background_fullscreen, "#1a1a1a"),
            color(&theme.text, "#b6b6b6"),
            color(&theme.overlay, "#1a1a1a"),
            color(&theme.overlay_text, "#d2d2d2"),
            color(&theme.accent, "#8c9b81"),
            color(&theme.folderview, "#242424"),
            color(&theme.folderview_topbar, "#383838"),
            color(&theme.widget, "#252525"),
            color(&theme.widget_border, "#2c2c2c"),
        )
    };
    format!(
        r#"
window.qimgv {{ background-color: {bg}; color: {text}; }}
window.qimgv.fullscreen {{ background-color: {bg_full}; }}
window.qimgv-dialog {{ background-color: {widget}; color: {text}; }}
window.qimgv-dialog entry, window.qimgv-dialog spinbutton {{ background-color: {bg}; color: {text}; border: 1px solid {border}; }}
box.save-overlay, grid.info-overlay, label.zoom-indicator, label.video-controls,
box.transfer-overlay, label.status, box.qimgv-menu {{
    color: {overlay_text};
    background-color: alpha({overlay}, 0.92);
    border-radius: 6px;
}}
box.save-overlay {{ padding: 6px 10px; }}
grid.info-overlay {{ padding: 10px 14px; }}
label.zoom-indicator, label.video-controls {{ padding: 4px 10px; }}
box.transfer-overlay {{ padding: 12px 18px; }}
label.status {{ padding: 8px 12px; font-size: 14px; }}
label.infobar {{ color: {overlay_text}; background-color: alpha({overlay}, 0.85); padding: 4px 12px; }}
box.qimgv-menu {{ padding: 4px 0; }}
box.qimgv-menu button {{ color: {overlay_text}; background: none; border: none; box-shadow: none; padding: 3px 10px; }}
box.qimgv-menu button:hover {{ background-color: alpha({accent}, 0.35); }}
box.qimgv-menu label.shortcut {{ opacity: 0.6; }}
scrolledwindow.thumb-panel {{ background-color: {topbar}; }}
scrolledwindow.folder-view, scrolledwindow.folder-view gridview {{ background-color: {folder}; color: {text}; }}
box.thumb-cell {{ padding: 4px; }}
gridview > child:selected, listview > row:selected {{ background-color: alpha({accent}, 0.55); }}
"#
    )
}

pub fn install(theme: &Theme, use_system: bool) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css(theme, use_system));
    // Above the user stylesheet (~/.config/gtk-4.0/gtk.css, priority 800): with
    // useSystemColorScheme off qimgv ignores system colors.
    gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_colors_reach_the_stylesheet() {
        let mut theme = Theme::from_ini(&qimgv_config::IniFile::default());
        theme.background = "#150b0e".into();
        theme.accent = "#ffb1c8".into();
        theme.text = "not a color".into();
        let css = css(&theme, false);
        assert!(css.contains("window.qimgv { background-color: #150b0e; color: #b6b6b6; }"));
        assert!(css.contains("alpha(#ffb1c8, 0.55)"));
    }
}
