//! The command line.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Window { demo: bool },
    Help,
    Version,
}

pub const HELP: &str = "\
Usage: meridian [--demo]
       meridian --help | --version

Calibrate and match your displays.

  --demo     Use two simulated displays and a simulated meter
  --help     Show this help and exit
  --version  Print the version and exit
";

/// What the arguments ask for, or the line to print for one that is not known.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Start, String> {
    let mut demo = false;
    let mut told = None;
    for arg in args {
        match arg.as_str() {
            "--demo" => demo = true,
            "--help" => told = told.or(Some(Start::Help)),
            "--version" => told = told.or(Some(Start::Version)),
            _ => return Err(format!("meridian: unknown option '{arg}'. Try 'meridian --help'.")),
        }
    }
    Ok(told.unwrap_or(Start::Window { demo }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(args: &[&str]) -> Result<Start, String> {
        parse(args.iter().map(ToString::to_string))
    }

    #[test]
    fn each_option_asks_for_its_own_thing() {
        assert_eq!(of(&[]), Ok(Start::Window { demo: false }));
        assert_eq!(of(&["--demo"]), Ok(Start::Window { demo: true }));
        assert_eq!(of(&["--demo", "--help"]), Ok(Start::Help));
        assert_eq!(of(&["--version"]), Ok(Start::Version));
    }

    #[test]
    fn an_unknown_option_is_named_in_one_line() {
        for args in [&["--hepl"][..], &["--help", "-x"], &["file.icc"]] {
            let said = of(args).unwrap_err();
            assert!(said.contains(args[args.len() - 1]) && !said.contains('\n'), "{said}");
        }
    }
}
