//! Lines for the log and answers on stdout that never end the program. `eprintln!` and `println!` panic when the
//! line cannot be written: a closed pipe, a full disk. The same file in every app.
//!
//! `say!` is for the log (stderr), `answer!` for what the program was asked to print (stdout).

#![allow(dead_code, unused_macros)]

use std::fmt::Arguments;
use std::io::Write;

/// Writes `text` and a newline in one call, so that the lines of two processes do not mix. A failure is dropped.
pub(crate) fn line(to: &mut dyn Write, text: Arguments) {
    let mut whole = text.to_string();
    whole.push('\n');
    let _ = to.write_all(whole.as_bytes()).and_then(|()| to.flush());
}

macro_rules! say {
    ($($text:tt)*) => {
        $crate::say::line(&mut std::io::stderr().lock(), format_args!($($text)*))
    };
}

macro_rules! answer {
    ($($text:tt)*) => {
        $crate::say::line(&mut std::io::stdout().lock(), format_args!($($text)*))
    };
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn a_full_disk_does_not_end_the_program() {
        let mut full = std::fs::File::options().write(true).open("/dev/full").unwrap();
        line(&mut full, format_args!("lost {}", 1));
    }

    #[test]
    fn a_closed_pipe_does_not_end_the_program() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        drop(reader);
        line(&mut writer, format_args!("lost"));
    }

    #[test]
    fn a_line_arrives_whole_with_its_newline() {
        let mut got = Vec::new();
        line(&mut got, format_args!("09:00 {}", "started"));
        assert_eq!(got, b"09:00 started\n");
    }
}
