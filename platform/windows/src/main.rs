#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
//! The portable Windows build.
//!
//! One executable, no installer, no registry and nothing written anywhere:
//! unzip it and run it, from a USB stick if you like. Everything it does is
//! said on the command line, which is also what makes it useful from a
//! shortcut or a script — the same way the GTK build is used from a
//! compositor keybind.
//!
//! What the window changes is kept in `whitescreen.ini` beside the
//! executable, never in the registry, so the stick carries the settings with
//! it. If that directory is read-only -- a download folder, a share -- the
//! file falls back to the user's own profile rather than failing to save; see
//! `config`.

#[cfg(windows)]
use whitescreen_core::listing;

#[cfg(not(windows))]
fn main() {
    // The workspace builds on Linux too, where this binary is a stub rather
    // than a compile error: the parts it drives are Win32.
    eprintln!("whitescreen: this executable is the Windows build; use the GTK app here");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use whitescreen_win::{
        ControlWindow, Session, VERSION, alert_on_panic, attach_console, can_print, claim_instance,
        cli, forward, monitors, raise,
    };

    // Printing comes before anything is parsed: a usage error has to reach
    // whoever typed it, and a windowed program has to ask for a console.
    attach_console();
    if !can_print() {
        // Double-clicked, so a panic would take the window away and leave
        // nothing behind to say why.
        alert_on_panic();
    }

    // Whether anything was asked for at all. `whitescreen.exe` on its own
    // opens the window; any flag means the caller wants the thing it names.
    let bare = std::env::args().len() <= 1;

    let opts = match cli::parse(std::env::args().skip(1)) {
        Ok(opts) => opts,
        Err(message) => return fail(format!("{message}\n\nTry 'whitescreen --help'.")),
    };

    match opts.action {
        cli::Action::Help => {
            print!("{}", cli::USAGE);
            return std::process::ExitCode::SUCCESS;
        }
        cli::Action::Version => {
            println!("whitescreen {VERSION}");
            return std::process::ExitCode::SUCCESS;
        }
        cli::Action::ListMonitors { json } => {
            list(&monitors(), json);
            return std::process::ExitCode::SUCCESS;
        }
        cli::Action::Show | cli::Action::Hide => {}
    }

    // One instance, as the GTK build has one: a second invocation hands its
    // arguments to the window already running rather than opening a rival.
    // That is what makes two keybinds -- one to show a colour, one to take
    // it down -- reach the same window.
    //
    // A failure to ask is not a failure to run: an instance that cannot
    // find the mutex carries on alone, because a tool that refuses to work
    // because of a mutex is worse than two windows.
    let instance = claim_instance().unwrap_or(None);
    if instance.is_none() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if bare {
            // Nothing was asked for, so the useful thing is to show the
            // window that is already open.
            if raise() {
                return std::process::ExitCode::SUCCESS;
            }
        } else if forward(&args) {
            return std::process::ExitCode::SUCCESS;
        }
        // Nobody answered. The mutex holder may be starting up or shutting
        // down, so this instance does the work itself rather than dropping
        // it on the floor.
    }

    // --hide only ever means "the instance already running": there is
    // nothing of our own to take down. Forwarding above is the whole of it,
    // so reaching here means there was nobody to tell.
    if opts.action == cli::Action::Hide {
        return fail("nothing is running to hide");
    }

    let mut session = match Session::new(&opts) {
        Ok(session) => session,
        Err(e) => return fail(e),
    };

    // A bare invocation is "show me the app"; one that puts something on the
    // screens does that and nothing else, so a keybind gets the colour and
    // not a control panel. The same rule as the GTK build.
    if bare {
        // The instance guard lives as long as the window: dropping it is
        // what lets the next invocation become the one instance.
        let _instance = instance;
        return match ControlWindow::new(session).and_then(|window| window.run()) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(e) => fail(e),
        };
    }

    let (chosen, unmatched) = session.chosen();
    if chosen.is_empty() {
        // Nothing to cover: either every pattern missed, or there is no
        // screen to miss. Naming what is there turns a mistyped pattern
        // into a one-line fix instead of a second run with
        // --list-monitors, which is what the GTK build does too.
        return fail(if unmatched.is_empty() {
            "no monitors are attached".to_string()
        } else {
            format!("no monitor matches {}\nattached: {}", unmatched.join(", "), attached())
        });
    }
    // Something missed, but something else matched: a warning, not a
    // failure, though the exit code still says so below.
    for pattern in &unmatched {
        eprintln!("whitescreen: no monitor matches {pattern}");
    }

    if let Err(e) = session.run() {
        return fail(e);
    }
    // Something was wrong with the invocation even though the colour went
    // up: say so in the exit code, as the GTK build does.
    if unmatched.is_empty() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

/// The monitor names that are there, for when a pattern matched none.
#[cfg(windows)]
fn attached() -> String {
    whitescreen_win::monitors().iter().map(|m| m.key.clone()).collect::<Vec<_>>().join(", ")
}

/// Report a fatal problem, and give up.
///
/// Printed where printing works, and shown in a message box where it does
/// not: a windowed program launched from Explorer has nowhere to print, and
/// a tool that fails silently when double-clicked is one nobody can
/// diagnose.
#[cfg(windows)]
fn fail(message: impl std::fmt::Display) -> std::process::ExitCode {
    eprintln!("whitescreen: {message}");
    if !whitescreen_win::can_print() {
        whitescreen_win::alert(&message.to_string());
    }
    std::process::ExitCode::FAILURE
}

/// Print the monitor list.
///
/// The shape is the core's, not this file's: both builds promise the same
/// output, so neither of them writes it.
#[cfg(windows)]
fn list(screens: &[whitescreen_win::Monitor], json: bool) {
    let rows: Vec<listing::Screen> = screens
        .iter()
        .map(|m| listing::Screen {
            key: &m.key,
            model: &m.name,
            width: m.width,
            height: m.height,
            scale: f64::from(m.scale),
            refresh_mhz: i64::from(m.refresh_mhz),
            primary: Some(m.primary),
        })
        .collect();
    print!("{}", if json { listing::json(&rows) } else { listing::plain(&rows) });
}
