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
use meridian_core::argyll::spotread::{Reply, parse_reply};
use meridian_core::color::Xyz;

/// A Spyder 5 takes about 20 seconds to settle on a reading in complete darkness.
const REPLY_LIMIT: Duration = Duration::from_secs(45);
/// Time for the panel to show a change before it is measured.
const PANEL_SETTLE: Duration = Duration::from_millis(400);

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
    /// Setting `cancel` ends any wait with an error.
    pub fn start(display_type: &str, cancel: Arc<AtomicBool>) -> Result<Self, MeterError> {
        let mut command = Command::new("spotread");
        command.args(["-c", "1", "-y", display_type, "-x"]);
        Self::spawn(command, cancel)
    }

    fn spawn(mut command: Command, cancel: Arc<AtomicBool>) -> Result<Self, MeterError> {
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
        meter.wait()?;
        Ok(meter)
    }

    /// Waits for spotread to be ready for a key.
    fn wait(&mut self) -> Result<Option<Xyz>, MeterError> {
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
                Reply::Ready(reading) => return Ok(reading),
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
        self.wait()?.ok_or_else(|| failed("spotread gave no reading"))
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
        let script = format!("printf '{PROMPT}'; while read -r k; do [ \"$k\" = q ] && exit; {on_key}; done");
        let mut c = Command::new("sh");
        c.args(["-c", &script]);
        SpotreadMeter::spawn(c, cancel)
    }

    #[test]
    fn each_read_returns_its_own_reading() {
        let on_key = format!("n=$((n+1)); printf '\\n Result is XYZ: %d.0 2.0 3.0, Yxy: 2.0 0.3 0.3\\n{PROMPT}' $n");
        let mut m = session(&on_key, Arc::default()).unwrap();
        assert_eq!(m.read(), Ok(Xyz::new(1.0, 2.0, 3.0)));
        assert_eq!(m.read(), Ok(Xyz::new(2.0, 2.0, 3.0)));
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
}
