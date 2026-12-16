//! Starts worker processes, and takes away everything they do not need.
//!
//! App code runs in these processes. If it escapes V8, it finds no files, no
//! network, no other programs and no secrets: only the sockets it was given.

#![allow(
    unsafe_code,
    reason = "system calls; this crate keeps them in one place"
)]

#[cfg(target_os = "linux")]
pub mod cgroup;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Cannot be undone. Call with a single thread running, because it applies to
/// the calling thread and those it starts later.
pub fn lock_down() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let result = linux::lock_down().map_err(|error| error.to_string());
    #[cfg(target_os = "macos")]
    let result = macos::lock_down();
    result.map_err(|error| format!("cannot lock down a worker process: {error}"))
}

/// What a worker is given.
pub struct Handover {
    /// Open files it may read before it locks itself down.
    pub files: Vec<File>,
    pub sockets: Vec<UnixStream>,
    #[cfg(target_os = "linux")]
    pub group: Option<File>,
}

/// Starts this program again as a worker. It learns the numbers of its files
/// and sockets from its last argument, which [`received`] reads.
///
/// On Linux the worker dies with the thread that calls this, so it must not be a
/// short-lived one.
pub fn command(arguments: &[&str], handover: Handover) -> io::Result<Command> {
    let files = handover.files.into_iter().map(OwnedFd::from);
    let sockets = handover.sockets.into_iter().map(OwnedFd::from);
    let open: Vec<OwnedFd> = files.chain(sockets).collect();
    let numbers: Vec<String> = open.iter().map(|fd| fd.as_raw_fd().to_string()).collect();

    // On Linux, this is the program that is running, even if a deploy has put
    // another one in its place. A new version's worker could not read our app.
    #[cfg(target_os = "linux")]
    let mut command = Command::new("/proc/self/exe");
    #[cfg(target_os = "linux")]
    command.arg0(std::env::current_exe()?);
    #[cfg(not(target_os = "linux"))]
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(arguments)
        .arg(numbers.join(","))
        // The worker gets no secrets from our environment.
        .env_clear()
        // Ctrl+C in a terminal goes to a whole group. The server decides when
        // its workers stop, so that it can finish running requests.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "linux")]
    let group = handover.group;
    let prepare = move || {
        for fd in &open {
            // Everything else this process has open closes when the worker starts.
            check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, 0) })?;
        }
        #[cfg(target_os = "linux")]
        {
            // Die with the server, even while stuck in code that never notices
            // its socket closing.
            check(unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) })?;
            if let Some(group) = &group {
                let written = unsafe { libc::write(group.as_raw_fd(), c"0".as_ptr().cast(), 1) };
                check(written as i32)?;
            }
        }
        Ok(())
    };
    // SAFETY: between fork and exec, it only makes the system calls above.
    unsafe { command.pre_exec(prepare) };
    Ok(command)
}

fn check(result: i32) -> io::Result<()> {
    match result {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Takes over what the server handed to this process. Call it once, before
/// opening anything.
///
/// The first `files` numbers are files, and the rest are sockets.
pub fn received(numbers: &str, files: usize) -> Option<(Vec<File>, Vec<UnixStream>)> {
    let numbers: Option<Vec<RawFd>> = numbers.split(',').map(|text| text.parse().ok()).collect();
    let numbers = numbers?;
    if numbers.len() < files || numbers.iter().any(|fd| *fd <= 2) {
        return None;
    }
    let (files, sockets) = numbers.split_at(files);
    // SAFETY: the server opened these for us, and nothing here uses them yet.
    unsafe {
        Some((
            files.iter().map(|fd| File::from_raw_fd(*fd)).collect(),
            (sockets.iter())
                .map(|fd| UnixStream::from_raw_fd(*fd))
                .collect(),
        ))
    }
}

/// On macOS nothing ends a worker whose server is gone while it is stuck in app
/// code. Linux does this itself.
pub fn exit_with_server() {
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| {
        loop {
            // SAFETY: cannot fail and has no effects.
            if unsafe { libc::getppid() } == 1 {
                std::process::exit(0);
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}
