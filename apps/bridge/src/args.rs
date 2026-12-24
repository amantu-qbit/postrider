//! The command line.

use crate::host::Keychain;
use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = "\
pr-bridge --ui <folder> --data <folder> [options]

  --ui <folder>        the built interface (ui/dist)
  --data <folder>      where mail is kept; created if missing
  --port <number>      default: any free port
  --ca <file>          trust these certificates as well (PEM), for test servers
  --keychain <kind>    file (default), missing or broken

The first line printed is the address to open. POSTRIDER_LOG=1 writes a log to stderr.";

#[derive(Debug, PartialEq)]
pub struct Args {
    pub ui: PathBuf,
    pub data: PathBuf,
    pub port: u16,
    pub ca: Option<PathBuf>,
    pub keychain: Keychain,
}

impl Args {
    pub fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let (mut ui, mut data, mut port, mut ca, mut keychain) =
            (None, None, 0, None, Keychain::File);
        while let Some(arg) = args.next() {
            let name = arg.to_str().unwrap_or_default().to_owned();
            let mut value = || args.next().ok_or(format!("{name} needs a value"));
            match name.as_str() {
                "--ui" => ui = Some(value()?.into()),
                "--data" => data = Some(value()?.into()),
                "--ca" => ca = Some(value()?.into()),
                "--port" => {
                    port = value()?
                        .to_str()
                        .and_then(|p| p.parse().ok())
                        .ok_or("--port needs a number")?
                }
                "--keychain" => {
                    keychain = value()?
                        .to_str()
                        .and_then(Keychain::named)
                        .ok_or("--keychain is file, missing or broken")?;
                }
                _ => return Err(format!("Unknown option {}", arg.display())),
            }
        }
        Ok(Self {
            ui: ui.ok_or("--ui is missing")?,
            data: data.ok_or("--data is missing")?,
            port,
            ca,
            keychain,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        Args::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn needs_a_place_for_everything() {
        assert!(
            parse(&[]).is_err()
                && parse(&["--ui", "a"]).is_err()
                && parse(&["--data", "b"]).is_err()
        );
        let args = parse(&["--data", "b", "--ui", "a"]).unwrap();
        assert_eq!(
            args,
            Args {
                ui: "a".into(),
                data: "b".into(),
                port: 0,
                ca: None,
                keychain: Keychain::File
            }
        );
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        let with = |more: &[&str]| parse(&[&["--ui", "a", "--data", "b"], more].concat());
        for bad in [
            &["--port"][..],
            &["--port", "x"],
            &["--port", "70000"],
            &["--keychain", "yes"],
            &["--verbose"],
            &["c"],
        ] {
            assert!(with(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            with(&["--port", "8080", "--keychain", "missing"])
                .unwrap()
                .port,
            8080
        );
    }
}
