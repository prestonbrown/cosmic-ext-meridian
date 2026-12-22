//! The "About Meridian" drawer, as COSMIC's own apps show it.

use cosmic::widget::about::About;
use cosmic::widget::icon;

use crate::APP_NAME;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

pub fn info() -> About {
    About::default()
        .name(APP_NAME)
        .icon(icon::from_name(meridian_hw::APP_ID))
        .version(env!("CARGO_PKG_VERSION"))
        .author("Preston Brown")
        .comments("Calibrate and match your displays")
        .license("GPL-3.0-or-later")
        .license_url("https://spdx.org/licenses/GPL-3.0-or-later")
        .links([
            ("Repository", REPOSITORY.to_string()),
            ("Support", format!("{REPOSITORY}/issues")),
        ])
}

/// The entry that opens and closes the drawer.
pub fn label() -> String {
    format!("About {APP_NAME}…")
}

#[cfg(test)]
mod tests {
    use cosmic::Application as _;
    use cosmic::app::Core;

    use super::*;
    use crate::{App, Flags, Message};

    fn app() -> App {
        App::init(Core::default(), Flags { demo: true }).0
    }

    #[test]
    fn the_entry_opens_the_drawer_and_closes_it() {
        let mut app = app();
        assert!(!app.core().show_context());
        let _ = app.update(Message::About);
        assert!(app.core().show_context());
        let _ = app.update(Message::About);
        assert!(!app.core().show_context());
    }

    #[test]
    fn escape_closes_the_drawer_before_anything_else() {
        let mut app = app();
        app.page = crate::Page::ChooseByEye;
        let _ = app.update(Message::About);
        let _ = app.on_escape();
        assert!(!app.core().show_context());
        assert!(matches!(app.page, crate::Page::ChooseByEye));
    }

    #[test]
    fn shows_the_version_in_cargo_toml() {
        let manifest = include_str!("../../Cargo.toml");
        let version = manifest
            .lines()
            .find_map(|l| l.strip_prefix("version = \""))
            .and_then(|l| l.strip_suffix('"'))
            .expect("the workspace manifest names a version");
        let shown = format!("{:?}", info());
        assert!(shown.contains(&format!("version: Some(\"{version}\")")), "{shown}");
    }
}
