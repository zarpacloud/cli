//! What `zarpa env` reads from the person: a value typed at a hidden
//! prompt or piped on stdin, and the typed confirmation of a replacement.
use super::env::EnvArgs;
use super::{Failure, usage};
use crate::http::Secret;
use std::io::{Read, Write};

/// Reads the value: a prompt with the echo off on a terminal, else all of
/// stdin (one trailing newline dropped).
pub(super) fn read_value(
    args: &EnvArgs,
    name: &str,
    input: &mut dyn Read,
    err: &mut dyn Write,
) -> Result<Secret, Failure> {
    let raw = if args.tty {
        // The terminal's echo is off while the value is typed (rpassword
        // on Unix and Windows alike); it is never echoed or logged. Ctrl-C
        // during the prompt turns the echo back on before exiting.
        let _ = err.flush();
        restore_echo_on_interrupt();
        rpassword::prompt_password(format!("Value for {name} (typing is hidden): "))
            .map_err(|e| usage(format!("cannot read the value from the terminal ({e}); pipe it on stdin instead")))?
    } else {
        let mut buf = Vec::new();
        input
            .take(MAX_VALUE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| usage(format!("cannot read the value from stdin: {e}")))?;
        if buf.len() as u64 > MAX_VALUE_BYTES {
            return Err(usage(format!("the value is larger than {} KB", MAX_VALUE_BYTES / 1024)));
        }
        String::from_utf8(buf).map_err(|_| usage("the value is not UTF-8 text"))?
    };
    let value = raw.strip_suffix('\n').map(|v| v.strip_suffix('\r').unwrap_or(v)).unwrap_or(&raw).to_string();
    if value.is_empty() {
        return Err(usage(
            "the value is empty: type it at the prompt or pipe it (printf %s \"$VALUE\" | zarpa env set NAME)",
        ));
    }
    Ok(Secret::new(value))
}

/// The largest value `env set` takes (the engine's own limit is lower).
pub const MAX_VALUE_BYTES: u64 = 64 * 1024;

/// Ctrl-C at the hidden prompt would leave the terminal without echo:
/// the terminal's settings are saved first and put back on the signal.
#[cfg(unix)]
fn restore_echo_on_interrupt() {
    use std::os::fd::AsRawFd;
    let Ok(tty) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty") else { return };
    let mut saved = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: tcgetattr fills `saved` for a valid terminal fd.
    if unsafe { libc::tcgetattr(tty.as_raw_fd(), saved.as_mut_ptr()) } != 0 {
        return;
    }
    // SAFETY: initialized by the successful call above.
    let saved = unsafe { saved.assume_init() };
    let _ = ctrlc::set_handler(move || {
        // SAFETY: restores the settings read above on the same terminal.
        unsafe { libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &saved) };
        std::process::exit(130);
    });
}

#[cfg(not(unix))]
fn restore_echo_on_interrupt() {}

/// `--overwrite` replaces a value apps rely on: on a terminal the person
/// types the variable's name (unless `--yes`); without one, `--yes` is
/// required. Nothing is sent before this passes.
pub(super) fn confirm_overwrite(
    args: &EnvArgs,
    name: &str,
    yes: bool,
    input: &mut dyn Read,
    err: &mut dyn Write,
) -> Result<(), Failure> {
    if yes {
        return Ok(());
    }
    if !args.tty {
        return Err(usage(format!(
            "--overwrite replaces the value of {name}, which apps rely on; without a terminal pass --yes to confirm"
        )));
    }
    write!(err, "This replaces the value of {name}: apps using the current one stop working. Type {name} to confirm: ")
        .map_err(super::runtime)?;
    let _ = err.flush();
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    // One line, at most 256 bytes: the name is all that is read.
    while line.len() < 256 && input.read(&mut byte).map_err(|e| usage(format!("cannot read the answer: {e}")))? == 1 {
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    if String::from_utf8_lossy(&line).trim() != name {
        return Err(usage("not confirmed: nothing was changed"));
    }
    Ok(())
}
