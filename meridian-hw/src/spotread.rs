//! One long-lived `spotread` process. Starting one takes about five seconds, so readings
//! share it.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use meridian_core::adjust::{Meter, MeterError};
use meridian_core::argyll::spotread::{Reply, Zeroing, parse_reply};
use meridian_core::color::Xyz;

/// A Spyder 5 takes about 20 seconds to settle on a reading in complete darkness.
const REPLY_LIMIT: Duration = Duration::from_secs(45);
/// Time for the panel to show a change before it is measured.
const PANEL_SETTLE: Duration = Duration::from_millis(400);

/// A connected meter and the display types it can correct for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeterInfo {
    pub name: String,
    pub display_types: Vec<DisplayType>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayType {
    /// spotread's `-y` letter.
    pub letter: String,
    pub name: String,
}

impl MeterInfo {
    /// Spyder 4 and 5 know only generic displays until the maker's data is imported.
    pub fn needs_import(&self) -> bool {
        let spyder = self.name.contains("Spyder4") || self.name.contains("Spyder5");
        spyder && !self.display_types.iter().any(|t| t.name.contains("LED"))
    }

    /// Asks to be zeroed every time it is started, so that comes before putting it in place.
    pub fn zeroes_first(&self) -> bool {
        // "ColorMunki Display" and "ColorMunki Smile" are other instruments, which do not.
        let families = ["SpyderX", "i1 Pro", "i1 Monitor"];
        families.iter().any(|n| self.name.contains(n)) || self.name == "X-Rite ColorMunki"
    }
}

/// The connected meter, or `None`. Takes a few seconds, because Argyll looks at every port.
pub fn connected_meter() -> std::io::Result<Option<MeterInfo>> {
    let out = Command::new("spotread").arg("-?").stdin(Stdio::null()).output()?;
    let text = [out.stdout, out.stderr].concat();
    Ok(parse_usage(&String::from_utf8_lossy(&text)))
}

/// Reads the first instrument and its display types from spotread's usage text.
fn parse_usage(text: &str) -> Option<MeterInfo> {
    let mut lines = text.lines();
    let first = lines.find(|l| l.trim_start().starts_with("1 = '"))?;
    // Serial ports are listed too, without an instrument name.
    let name = first.split_once('(')?.1.trim_end().strip_suffix(")'")?.to_string();
    let mut display_types = Vec::new();
    let options = lines.skip_while(|l| !l.starts_with(" -y"));
    for (i, line) in options.enumerate() {
        if i > 0 && line.starts_with(" -") {
            break;
        }
        let line = line.trim_start_matches(" -y").trim_start();
        let Some((letters, rest)) = line.split_once(' ') else {
            break;
        };
        // `Spyder5: LCD, White LED Backlight`; `Other:` describes other instruments.
        let Some((owner, label)) = rest.trim().split_once(": ") else {
            continue;
        };
        if owner != "Other" {
            display_types.push(DisplayType {
                letter: letters.split('|').next_back().unwrap_or(letters).to_string(),
                name: label.split('[').next().unwrap_or(label).trim().to_string(),
            });
        }
    }
    Some(MeterInfo { name, display_types })
}

/// USB vendor and product of every meter Argyll can read a display with.
const METERS: [(&str, &[&str]); 8] = [
    ("04d8", &["f8da"]),
    ("04db", &["005b"]),
    ("0670", &["0001"]),
    (
        "0765",
        &["5001", "5010", "5020", "6003", "6008", "6009", "d092", "d094"],
    ),
    ("085c", &["0100", "0200", "0300", "0400", "0500", "0a00", "0a0a"]),
    ("0971", &["2000", "2001", "2003", "2005", "2007"]),
    ("2457", &["4000"]),
    ("273f", &["1001", "1004"]),
];

fn is_meter(vendor: &str, product: &str) -> bool {
    METERS
        .iter()
        .any(|(v, products)| *v == vendor && products.contains(&product))
}

/// Whether a meter is plugged in over USB. Cheap enough to ask often.
pub fn meter_plugged_in() -> bool {
    let devices = std::fs::read_dir("/sys/bus/usb/devices")
        .into_iter()
        .flatten()
        .flatten();
    devices.into_iter().any(|e| {
        let id = |name| std::fs::read_to_string(e.path().join(name)).unwrap_or_default();
        is_meter(id("idVendor").trim(), id("idProduct").trim())
    })
}

/// Takes the display corrections out of the maker's installer, for this user.
pub fn import_maker_data(installer: &std::path::Path) -> Result<(), String> {
    let out = Command::new("oeminst")
        .arg(installer)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not start Argyll's oeminst: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let said = [out.stdout, out.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    Err(said
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .unwrap_or("no message")
        .trim()
        .to_string())
}

/// Has the user set the meter up for zeroing.
pub type Ask<'a> = &'a mut dyn FnMut(&Zeroing, bool) -> Result<(), MeterError>;

pub struct SpotreadMeter {
    child: Child,
    stdin: ChildStdin,
    output: Receiver<Vec<u8>>,
    cancel: Arc<AtomicBool>,
}

fn failed(e: impl std::fmt::Display) -> MeterError {
    MeterError::Failed(e.to_string())
}

impl SpotreadMeter {
    /// Starts a session on the first meter. `display_type` is spotread's `-y` letter.
    /// Setting `cancel` ends any wait with an error. A meter that must find its zero first has
    /// `ask` called, which returns once the meter is set up for that. Its second argument is
    /// whether the last try failed.
    pub fn start(display_type: &str, cancel: Arc<AtomicBool>, ask: Ask<'_>) -> Result<Self, MeterError> {
        let mut command = Command::new("spotread");
        command.args(["-c", "1", "-y", display_type, "-x"]);
        Self::spawn(command, cancel, ask)
    }

    fn spawn(mut command: Command, cancel: Arc<AtomicBool>, ask: Ask<'_>) -> Result<Self, MeterError> {
        let mut child = command
            .env("ARGYLL_NOT_INTERACTIVE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Ctrl-C must reach Meridian only, so it can end the session and restore the monitor.
            .process_group(0)
            .spawn()
            .map_err(|e| MeterError::Failed(format!("could not start spotread: {e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| failed("no stdin"))?;
        let mut stdout = child.stdout.take().ok_or_else(|| failed("no stdout"))?;
        let (tx, output) = channel();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = stdout.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut meter = Self {
            child,
            stdin,
            output,
            cancel,
        };
        let mut how = Zeroing::Dark;
        loop {
            let failed_before = match meter.wait()? {
                Reply::Zero(asked) => {
                    how = asked;
                    false
                }
                Reply::ZeroFailed => true,
                _ => return Ok(meter),
            };
            ask(&how, failed_before)?;
            meter.key(" ").map_err(failed)?;
        }
    }

    /// Waits for spotread to be ready for a key. Never returns `Pending` or `Failed`.
    fn wait(&mut self) -> Result<Reply, MeterError> {
        let deadline = Instant::now() + REPLY_LIMIT;
        let mut raw = Vec::new();
        loop {
            match self.output.recv_timeout(Duration::from_millis(100)) {
                Ok(bytes) => raw.extend(bytes),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    let said = String::from_utf8_lossy(&raw);
                    return Err(MeterError::Failed(format!("spotread ended: {}", said.trim())));
                }
            }
            match parse_reply(&String::from_utf8_lossy(&raw)) {
                reply @ (Reply::Ready(_) | Reply::Zero(_) | Reply::ZeroFailed) => return Ok(reply),
                Reply::Failed(why) => return Err(MeterError::Failed(why)),
                Reply::Pending => {}
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Err(failed("canceled"));
            }
            if Instant::now() > deadline {
                return Err(failed("the meter did not answer"));
            }
        }
    }

    fn key(&mut self, key: &str) -> std::io::Result<()> {
        // In this mode spotread acts on a key once the line ends.
        writeln!(self.stdin, "{key}")?;
        self.stdin.flush()
    }
}

impl Meter for SpotreadMeter {
    fn read(&mut self) -> Result<Xyz, MeterError> {
        thread::sleep(PANEL_SETTLE);
        self.key(" ").map_err(failed)?;
        match self.wait()? {
            Reply::Ready(Some(reading)) => Ok(reading),
            Reply::Zero(_) | Reply::ZeroFailed => Err(failed("the meter needs zeroing again; start over to do that")),
            _ => Err(failed("spotread gave no reading")),
        }
    }
}

impl Drop for SpotreadMeter {
    fn drop(&mut self) {
        // The second q answers the "give up?" prompt of a reading the first one interrupted.
        let _ = self.key("q");
        for _ in 0..20 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            let _ = self.key("q");
            thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROMPT: &str = "Hit ESC or Q to exit, any other key to take a reading: ";

    /// A stand-in spotread: prompts, then runs `on_key` for each line it receives.
    fn session(on_key: &str, cancel: Arc<AtomicBool>) -> Result<SpotreadMeter, MeterError> {
        started("", on_key, cancel, &mut |how, _| panic!("asked for {how:?}"))
    }

    fn started(first: &str, on_key: &str, cancel: Arc<AtomicBool>, ask: Ask<'_>) -> Result<SpotreadMeter, MeterError> {
        let script = format!("{first} printf '{PROMPT}'; while read -r k; do [ \"$k\" = q ] && exit; {on_key}; done");
        let mut c = Command::new("sh");
        c.args(["-c", &script]);
        SpotreadMeter::spawn(c, cancel, ask)
    }

    #[test]
    fn each_read_returns_its_own_reading() {
        let on_key = format!("n=$((n+1)); printf '\\n Result is XYZ: %d.0 2.0 3.0, Yxy: 2.0 0.3 0.3\\n{PROMPT}' $n");
        let mut m = session(&on_key, Arc::default()).unwrap();
        assert_eq!(m.read(), Ok(Xyz::new(1.0, 2.0, 3.0)));
        assert_eq!(m.read(), Ok(Xyz::new(2.0, 2.0, 3.0)));
    }

    const ZERO: &str = "printf '\\nPlace cap on the instrument,\\n and then hit any key to continue,\\n or hit Esc or Q to abort: '; read -r k";

    #[test]
    fn a_meter_that_needs_zeroing_asks_until_it_works() {
        let failed = "printf 'Calibration failed\\nHit any key to retry, or Esc or Q to abort:\\n'; read -r k;";
        let first = format!("{ZERO}; {failed} printf 'Calibration complete\\n';");
        let mut asked = Vec::new();
        let mut note = |how: &Zeroing, again: bool| {
            asked.push((how.clone(), again));
            Ok(())
        };
        let on_key = format!("printf 'Result is XYZ: 1.0 2.0 3.0, Yxy: 2.0 0.3 0.3\\n{PROMPT}'");
        let mut m = started(&first, &on_key, Arc::default(), &mut note).unwrap();
        assert_eq!(m.read(), Ok(Xyz::new(1.0, 2.0, 3.0)));
        assert_eq!(asked, [(Zeroing::Dark, false), (Zeroing::Dark, true)]);
    }

    #[test]
    fn a_meter_whose_zero_expires_during_a_run_says_so() {
        let mut m = session(ZERO, Arc::default()).unwrap();
        let Err(MeterError::Failed(why)) = m.read() else {
            panic!("expected a failure")
        };
        assert!(why.contains("zeroing"), "{why}");
    }

    #[test]
    fn only_meters_that_zero_at_every_start_are_zeroed_before_placing() {
        // Names as Argyll 3.3 gives them.
        for (name, first) in [
            ("Datacolor SpyderX", true),
            ("Datacolor SpyderX2", true),
            ("X-Rite i1 Pro 2", true),
            ("X-Rite ColorMunki", true),
            ("Datacolor Spyder5", false),
            ("X-Rite i1 DisplayPro, ColorMunki Display", false),
            ("ColorMunki Smile", false),
        ] {
            let meter = MeterInfo {
                name: name.into(),
                display_types: Vec::new(),
            };
            assert_eq!(meter.zeroes_first(), first, "{name}");
        }
    }

    #[test]
    fn other_devices_from_the_same_makers_are_not_meters() {
        assert!(is_meter("085c", "0a00") && is_meter("273f", "1004"));
        // A printer strip reader, and another maker's product with a meter's number.
        assert!(!is_meter("0765", "d020") && !is_meter("04d8", "0001"));
    }

    #[test]
    fn spotread_dying_is_an_error_with_its_last_words() {
        let mut m = session("echo unplugged; exit 1", Arc::default()).unwrap();
        let Err(MeterError::Failed(why)) = m.read() else {
            panic!("expected a failure")
        };
        assert!(why.contains("unplugged"), "{why}");
    }

    #[test]
    fn cancel_ends_a_reading_in_progress() {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut m = session("sleep 30", cancel.clone()).unwrap();
        cancel.store(true, Ordering::Relaxed);
        let begun = Instant::now();
        assert!(m.read().is_err());
        assert!(begun.elapsed() < Duration::from_secs(5));
    }

    const USAGE: &str = " -c listno            Set instrument port from the following list (default 1)\n    \
        1 = '/dev/bus/usb/008/015 (Datacolor Spyder5)'\n    2 = '/dev/ttyS0'\n \
        -y n|l                Spyder5: Generic Non-Refresh Display [Default,CB1]\n    \
        r|c                Spyder5: Generic Refresh Display [CB2]\n    \
        e                  Spyder5: LCD, White LED Backlight\n    \
        l|c                Other: l = LCD, c = CRT\n \
        -I illum             Set simulated instrument illumination: x\n";

    #[test]
    fn usage_names_the_meter_and_its_display_types() {
        let m = parse_usage(USAGE).unwrap();
        assert_eq!(m.name, "Datacolor Spyder5");
        let types: Vec<_> = m
            .display_types
            .iter()
            .map(|t| (t.letter.as_str(), t.name.as_str()))
            .collect();
        assert_eq!(
            types,
            [
                ("l", "Generic Non-Refresh Display"),
                ("c", "Generic Refresh Display"),
                ("e", "LCD, White LED Backlight")
            ]
        );
        assert!(!m.needs_import());
    }

    #[test]
    fn serial_ports_alone_are_not_a_meter_and_missing_data_is_noticed() {
        assert_eq!(parse_usage("    1 = '/dev/ttyS0'\n -y c|l  Other: l = LCD\n"), None);
        let bare = USAGE.replace("White LED", "Plain");
        assert!(parse_usage(&bare).unwrap().needs_import());
    }
}
