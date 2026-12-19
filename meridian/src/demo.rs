//! Debug builds only: `MERIDIAN_SCRIPT="expert calibrate start place place keep"` presses those buttons
//! in order, for looking at each page without a mouse.

use std::collections::VecDeque;

use meridian_hw::session::Command;

use crate::Message;

/// With `MERIDIAN_DEMO_INTERRUPTED` set, the first simulated display has a recovery file that
/// cannot be read.
pub fn leave_damaged_recovery(dir: &std::path::Path) {
    if std::env::var_os("MERIDIAN_DEMO_INTERRUPTED").is_some() {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join("SIM-WIDE-SIM-1.json"), "{");
    }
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
            "match" => Message::Matching(true),
            "separate" => Message::Matching(false),
            "calibrate" => Message::Calibrate(None),
            "start" => Message::WarmedUp,
            "check" => Message::Check(0),
            "results" => Message::Results(0),
            "recover" => Message::Recover,
            "accept" => Message::KeepCurrent,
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
