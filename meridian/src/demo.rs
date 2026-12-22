//! Debug builds only: `MERIDIAN_SCRIPT="expert calibrate start place place keep"` presses those buttons
//! in order, for looking at each page without a mouse.

use std::collections::VecDeque;

use meridian_core::eye::Look;
use meridian_hw::eye::Setting;
use meridian_hw::session::Command;

use crate::Message;
use crate::eye::{Press, Show};

/// With `MERIDIAN_DEMO_INTERRUPTED` set, the first simulated display has a recovery file that
/// cannot be read.
pub fn leave_damaged_recovery(dir: &std::path::Path) {
    if std::env::var_os("MERIDIAN_DEMO_INTERRUPTED").is_some() {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join("SIM-WIDE-SIM-1.json"), "{");
    }
}

/// The output that stands in for a simulated display's, from
/// `MERIDIAN_DEMO_OUTPUTS="SIM-1=HEADLESS-1 SIM-2=HEADLESS-2"`.
pub fn real_output(connector: &str) -> String {
    let pairs = std::env::var("MERIDIAN_DEMO_OUTPUTS").unwrap_or_default();
    let found = pairs.split_whitespace().filter_map(|p| p.split_once('='));
    let mut found = found.filter(|(sim, _)| *sim == connector);
    found.next().map_or(connector, |(_, real)| real).to_string()
}

pub struct Script(VecDeque<String>);

impl Script {
    pub fn from_env() -> Self {
        let words = std::env::var("MERIDIAN_SCRIPT").unwrap_or_default();
        Self(words.split_whitespace().map(String::from).collect())
    }

    /// The next press, if the app is ready for it. `place` waits for the question about the
    /// meter, `keep` and `undo` for the result.
    pub fn next(&mut self, busy: bool, placing: bool, review: bool) -> Option<Message> {
        let word = self.0.front()?.as_str();
        let message = match word {
            "place" if placing => Message::Command(Command::Continue),
            "keep" if review => Message::Command(Command::Keep),
            "undo" if review => Message::Command(Command::Undo),
            "place" | "keep" | "undo" => return None,
            _ if busy => return None,
            "expert" => Message::Expert,
            "help" => Message::Help,
            "about" => Message::About,
            "match" => Message::Matching(true),
            "separate" => Message::Matching(false),
            "calibrate" => Message::Calibrate(None),
            "start" => Message::WarmedUp,
            "check" => Message::Check(0),
            "results" => Message::Results(0),
            "brighter" => Message::Luminance(240),
            "eye" => Message::ByEye,
            "first" => Message::Beside(0),
            "second" => Message::Beside(1),
            "gray" => Message::Eye(Press::Show(Show::Gray)),
            "picture" => Message::Eye(Press::Show(Show::Photo)),
            "cooler" => Message::Eye(Press::Move(Setting {
                look: Look { warmth: -8, green: 0 },
                brightness: 60,
                beside: Some(50),
            })),
            "both" => Message::Eye(Press::Both(90)),
            "same" => Message::Eye(Press::Keep),
            "different" => Message::Eye(Press::Undo),
            "save" => Message::SaveSetup,
            "use" => Message::UseSetup(0),
            "recover" => Message::Recover,
            "accept" => Message::KeepCurrent,
            name if name.starts_with("name:") => Message::SetupName(name[5..].into()),
            goal => Message::Goal(
                ["vivid", "accurate", "photo", "print"]
                    .iter()
                    .position(|g| *g == goal)?,
            ),
        };
        self.0.pop_front();
        Some(message)
    }
}
