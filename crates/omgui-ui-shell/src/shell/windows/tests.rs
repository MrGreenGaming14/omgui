use super::*;
mod effect_state {
    use super::*;
    use omgui_ui_kit::theme::{Paint, TokenSet, Variant, builtin_tokens};
    use omgui_ui_kit::theme::{Backdrop, ChromePaint};
    use iced::Color;

    fn dark() -> TokenSet { (*builtin_tokens(Variant::Dark)).clone() }

    #[test]
    fn a_theme_without_window_keys_wants_the_system_defaults() {
        assert_eq!(desired_effects(&dark()), AppliedEffects::default());
        assert_eq!(desired_effects(&(*builtin_tokens(Variant::Light)).clone()), AppliedEffects::default());
    }

    #[test]
    fn chrome_colours_become_colorrefs_and_opt_dark_themes_into_the_caption_toggle() {
        let mut tokens = dark();
        tokens.window.caption_bg = ChromePaint::Paint(Paint::Literal(Color::from_rgb8(0x10, 0x20, 0x30))); // lint:allow
        let wanted = desired_effects(&tokens);
        assert_eq!(wanted.caption_bg, Some(0x0030_2010));
        assert_eq!((wanted.caption_fg, wanted.border), (None, None));
        assert!(wanted.dark_mode);
        tokens.window.caption_bg = ChromePaint::System;
        assert!(!desired_effects(&tokens).dark_mode, "dark mode follows an opted-in theme only");
    }

    #[test]
    fn opacity_maps_to_a_byte_and_plain_windows_ignore_it() {
        assert_eq!((opacity_alpha(1.0), opacity_alpha(0.85), opacity_alpha(0.4)), (255, 217, 102));
        let mut tokens = dark();
        tokens.window.opacity = 0.85;
        assert!((desired_effects(&tokens).opacity - 0.85).abs() < 1e-6);
        tokens.window.plain = true;
        assert_eq!(desired_effects(&tokens).opacity, 1.0);
    }

    #[test]
    fn pending_reports_each_window_once_until_the_state_changes() {
        let mut effects = Effects::default();
        let (a, b) = (window::Id::unique(), window::Id::unique());
        let base = AppliedEffects::default();
        let faded = AppliedEffects { opacity: 0.85, ..base };
        assert!(effects.pending([a, b], base).len() == 2, "an unseen window is applied");
        assert!(effects.pending([a, b], base).is_empty(), "same state is a no-op");
        assert_eq!(effects.pending([a, b], faded), vec![a, b]);
        assert!(effects.pending([a, b], faded).is_empty());
        let c = window::Id::unique();
        assert_eq!(effects.pending([a, b, c], faded), vec![c], "only the new window is applied");
        assert_eq!(effects.pending([a], base), vec![a], "reverting to defaults applies again");
    }

    #[test]
    fn a_requested_backdrop_gets_one_notice_and_stays_opaque() {
        let mut tokens = dark();
        tokens.window.backdrop = Backdrop::Mica;
        assert!(unsupported_notice(&tokens, true).is_some_and(|n| n.contains("renderer")));
        assert_eq!(desired_effects(&tokens).backdrop, Backdrop::None);
        assert!(unsupported_notice(&tokens, false).is_some_and(|n| n.contains("platform")));
        tokens.window.backdrop = Backdrop::None;
        assert!(unsupported_notice(&tokens, true).is_none());
        tokens.window.opacity = 0.9;
        assert!(unsupported_notice(&tokens, true).is_none(), "opacity works on Windows");
        assert!(unsupported_notice(&tokens, false).is_some());
    }
}
