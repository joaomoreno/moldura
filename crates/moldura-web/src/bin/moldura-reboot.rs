//! `moldura-reboot`: restart the board, optionally passing a reboot argument
//! to the kernel (`LINUX_REBOOT_CMD_RESTART2`).
//!
//! BusyBox `reboot` ignores positional arguments, so `reboot "0 tryboot"` cannot
//! set the Raspberry Pi firmware `tryboot` flag. The Raspberry Pi firmware driver
//! looks for ` tryboot` in the restart command passed through `reboot(2)`, which
//! is what this helper does after flushing filesystems.
//!
//! Usage: `moldura-reboot [--dry-run] [--no-remount] [ARG]`
//!   e.g. `moldura-reboot "0 tryboot"`

use std::ffi::CString;
use std::process::ExitCode;

/// The kernel copies at most 256 bytes (including the terminating NUL).
const MAX_ARG_LEN: usize = 255;

/// Writable mounts remounted read-only (best effort) before restarting.
const REMOUNT_RO_PATHS: &[&str] = &["/data"];

#[derive(Debug, PartialEq, Eq)]
struct Options {
    dry_run: bool,
    remount: bool,
    arg: Option<CString>,
}

fn parse_args<I, S>(args: I) -> Result<Options, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut opts = Options {
        dry_run: false,
        remount: true,
        arg: None,
    };
    for raw in args {
        let raw = raw.as_ref();
        match raw {
            "--dry-run" => opts.dry_run = true,
            "--no-remount" => opts.remount = false,
            "-h" | "--help" => return Err(usage()),
            _ if raw.starts_with("--") => {
                return Err(format!("unknown option: {raw}\n{}", usage()))
            }
            _ => {
                if opts.arg.is_some() {
                    return Err(format!("only one reboot argument is allowed\n{}", usage()));
                }
                if raw.is_empty() {
                    return Err("reboot argument must not be empty".to_owned());
                }
                if raw.len() > MAX_ARG_LEN {
                    return Err(format!(
                        "reboot argument is {} bytes; the kernel accepts at most {MAX_ARG_LEN}",
                        raw.len()
                    ));
                }
                let c = CString::new(raw)
                    .map_err(|_| "reboot argument must not contain NUL bytes".to_owned())?;
                opts.arg = Some(c);
            }
        }
    }
    Ok(opts)
}

fn usage() -> String {
    "usage: moldura-reboot [--dry-run] [--no-remount] [ARG]\n  \
     e.g. moldura-reboot \"0 tryboot\""
        .to_owned()
}

#[cfg(target_os = "linux")]
fn remount_read_only(path: &str) {
    let Ok(c_path) = CString::new(path) else {
        return;
    };
    // SAFETY: all pointers are valid NUL-terminated strings or null as allowed
    // by mount(2) for MS_REMOUNT.
    let rc = unsafe {
        libc::mount(
            std::ptr::null(),
            c_path.as_ptr(),
            std::ptr::null(),
            libc::MS_REMOUNT | libc::MS_RDONLY,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        eprintln!(
            "moldura-reboot: remount {path} read-only failed: {} (continuing)",
            std::io::Error::last_os_error()
        );
    }
}

#[cfg(target_os = "linux")]
fn sync_all() {
    // SAFETY: sync(2) has no preconditions.
    unsafe { libc::sync() };
}

#[cfg(target_os = "linux")]
fn restart(arg: Option<&CString>) -> std::io::Error {
    sync_all();
    let (cmd, ptr) = match arg {
        Some(a) => (libc::LINUX_REBOOT_CMD_RESTART2, a.as_ptr()),
        None => (libc::LINUX_REBOOT_CMD_RESTART, std::ptr::null()),
    };
    // SAFETY: raw reboot(2) syscall with the documented magic numbers; `ptr` is
    // either null (RESTART) or a valid NUL-terminated string (RESTART2) that
    // outlives the call.
    unsafe {
        libc::syscall(
            libc::SYS_reboot,
            libc::LINUX_REBOOT_MAGIC1,
            libc::LINUX_REBOOT_MAGIC2,
            cmd,
            ptr,
        );
    }
    // Only reached on failure.
    std::io::Error::last_os_error()
}

#[cfg(not(target_os = "linux"))]
fn sync_all() {}

#[cfg(not(target_os = "linux"))]
fn remount_read_only(_path: &str) {}

#[cfg(not(target_os = "linux"))]
fn restart(_arg: Option<&CString>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Unsupported, "reboot(2) requires Linux")
}

fn main() -> ExitCode {
    let opts = match parse_args(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    let arg_desc = opts
        .arg
        .as_ref()
        .map(|a| format!("RESTART2 \"{}\"", a.to_string_lossy()))
        .unwrap_or_else(|| "RESTART".to_owned());

    if opts.dry_run {
        println!("moldura-reboot: would restart with {arg_desc}");
        return ExitCode::SUCCESS;
    }

    eprintln!("moldura-reboot: restarting with {arg_desc}");
    sync_all();
    if opts.remount {
        for path in REMOUNT_RO_PATHS {
            remount_read_only(path);
        }
    }
    let err = restart(opts.arg.as_ref());
    eprintln!("moldura-reboot: reboot(2) failed: {err}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tryboot_argument() {
        let o = parse_args(["0 tryboot"]).unwrap();
        assert_eq!(o.arg.unwrap().to_str().unwrap(), "0 tryboot");
        assert!(!o.dry_run);
        assert!(o.remount);
    }

    #[test]
    fn no_argument_means_plain_restart() {
        let o = parse_args(Vec::<String>::new()).unwrap();
        assert!(o.arg.is_none());
    }

    #[test]
    fn parses_flags() {
        let o = parse_args(["--dry-run", "--no-remount", "0 tryboot"]).unwrap();
        assert!(o.dry_run);
        assert!(!o.remount);
        assert!(o.arg.is_some());
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_args(["a", "b"]).is_err());
        assert!(parse_args([""]).is_err());
        assert!(parse_args(["--bogus"]).is_err());
        assert!(parse_args(["x".repeat(MAX_ARG_LEN + 1)]).is_err());
        assert!(parse_args(["x".repeat(MAX_ARG_LEN)]).is_ok());
        assert!(parse_args(["a\0b"]).is_err());
    }
}
