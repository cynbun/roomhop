//! Console front door for Windows, installed as `roomhop.com` next to
//! `roomhop.exe`. The .exe is a windowed program so it never flashes a console
//! at startup, but that means terminals don't wait for it or show its output.
//! Typing `roomhop` picks the .com first (Windows tries .com before .exe), and
//! this forwards to the .exe with the terminal attached.

use std::process::{Command, ExitCode};

#[allow(dead_code)]
#[path = "brand.rs"]
mod brand;

fn main() -> ExitCode {
    let me = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("can't find myself: {e}");
            return ExitCode::FAILURE;
        }
    };
    let exe = me.with_file_name(format!("{}.exe", brand::BIN));
    if exe == me || !exe.exists() {
        eprintln!(
            "{} isn't next to this program; reinstall {}.",
            exe.display(),
            brand::NAME
        );
        return ExitCode::FAILURE;
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let background = args.is_empty() || matches!(args[0].to_str(), Some("daemon") | Some("run"));
    let mut cmd = Command::new(&exe);
    cmd.args(&args);
    if background {
        // The background app runs until quit from the tray; don't hold the terminal.
        return match cmd.spawn() {
            Ok(_) => {
                println!("Started. Look for the bunny on a screen in the tray.");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("couldn't start {}: {e}", exe.display());
                ExitCode::FAILURE
            }
        };
    }
    match cmd.status() {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("couldn't run {}: {e}", exe.display());
            ExitCode::FAILURE
        }
    }
}
