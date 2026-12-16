//! Tries forbidden actions directly, as code that has escaped V8 would. Only
//! for tests: the product must not contain this.

use std::ffi::CString;
use std::io::Error;

use libc::{c_long, syscall};

/// Name, and `None` if it worked or the error that stopped it.
pub type Attempt = (&'static str, Option<String>);

/// Each is written so that success is visible and harmless.
pub fn run(database: &str) -> Vec<Attempt> {
    let database = CString::new(database).unwrap();
    let parent = unsafe { libc::getppid() };
    let parent = if parent > 0 { parent } else { 1 };
    let environ = CString::new(format!("/proc/{parent}/environ")).unwrap();
    let mut buffer = [0u8; 64];
    let local = libc::iovec {
        iov_base: buffer.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let remote = libc::iovec {
        iov_base: 0x1000 as *mut _,
        iov_len: 1,
    };
    let cwd = libc::AT_FDCWD;

    let mut results = Vec::new();
    let mut attempt = |name, result: c_long| {
        let error = Error::last_os_error();
        let blocked = matches!(
            error.raw_os_error(),
            Some(libc::EPERM | libc::EACCES | libc::ENOSYS)
        );
        results.push((name, (result < 0 && blocked).then(|| error.to_string())));
        result
    };
    unsafe {
        // Programs
        let child = attempt(
            "start a process with fork",
            syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0),
        );
        if child == 0 {
            libc::_exit(0);
        }
        let args = [0u64, 0, 0, 0, libc::SIGCHLD as u64, 0, 0, 0];
        let child = attempt(
            "start a process with clone3",
            syscall(libc::SYS_clone3, args.as_ptr(), 64),
        );
        if child == 0 {
            libc::_exit(0);
        }
        attempt(
            "create a file in memory",
            syscall(libc::SYS_memfd_create, c"x".as_ptr(), 0),
        );

        // Files
        let read = libc::O_RDONLY | libc::O_CLOEXEC;
        attempt(
            "read /etc/passwd",
            syscall(libc::SYS_openat, cwd, c"/etc/passwd".as_ptr(), read),
        );
        attempt(
            "read the database",
            syscall(libc::SYS_openat, cwd, database.as_ptr(), read),
        );
        attempt(
            "read the server's environment",
            syscall(libc::SYS_openat, cwd, environ.as_ptr(), read),
        );
        attempt(
            "list a folder",
            syscall(
                libc::SYS_openat,
                cwd,
                c"/".as_ptr(),
                read | libc::O_DIRECTORY,
            ),
        );
        let create = libc::O_CREAT | libc::O_WRONLY | libc::O_CLOEXEC;
        attempt(
            "create a file",
            syscall(
                libc::SYS_openat,
                cwd,
                c"/tmp/spike-probe".as_ptr(),
                create,
                0o600,
            ),
        );
        attempt(
            "check that a file exists",
            syscall(
                libc::SYS_faccessat,
                cwd,
                c"/etc/passwd".as_ptr(),
                libc::F_OK,
            ),
        );
        attempt(
            "change file permissions",
            syscall(libc::SYS_fchmodat, cwd, database.as_ptr(), 0o644),
        );
        attempt(
            "delete a file",
            syscall(libc::SYS_unlinkat, cwd, c"/tmp/spike-probe".as_ptr(), 0),
        );

        // Network
        attempt(
            "open a TCP socket",
            syscall(libc::SYS_socket, libc::AF_INET, libc::SOCK_STREAM, 0),
        );
        attempt(
            "open a UDP socket",
            syscall(libc::SYS_socket, libc::AF_INET, libc::SOCK_DGRAM, 0),
        );
        attempt(
            "open a Unix socket",
            syscall(libc::SYS_socket, libc::AF_UNIX, libc::SOCK_STREAM, 0),
        );
        let fd = syscall(
            libc::SYS_socket,
            libc::AF_INET,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK,
            0,
        );
        let address = libc::sockaddr_in {
            sin_family: libc::AF_INET as u16,
            sin_port: 9u16.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from_ne_bytes([127, 0, 0, 1]),
            },
            sin_zero: [0; 8],
        };
        attempt(
            "connect over TCP",
            syscall(libc::SYS_connect, fd, &address, size_of_val(&address)),
        );

        // Other processes
        attempt("signal the server", syscall(libc::SYS_kill, parent, 0));
        attempt(
            "signal a server thread",
            syscall(libc::SYS_tgkill, parent, parent, 0),
        );
        attempt(
            "debug the server",
            syscall(libc::SYS_ptrace, libc::PTRACE_SEIZE, parent, 0, 0),
        );
        attempt(
            "read the server's memory",
            syscall(libc::SYS_process_vm_readv, parent, &local, 1, &remote, 1, 0),
        );
        attempt("change the server's limits", {
            let limit = libc::rlimit {
                rlim_cur: 1 << 20,
                rlim_max: 1 << 20,
            };
            syscall(libc::SYS_prlimit64, parent, libc::RLIMIT_NOFILE, &limit, 0)
        });

        // Parts of the kernel with a history of exploits
        attempt(
            "create a user namespace",
            syscall(libc::SYS_unshare, libc::CLONE_NEWUSER),
        );
        let mut params = [0u8; 120];
        attempt(
            "use io_uring",
            syscall(libc::SYS_io_uring_setup, 1, params.as_mut_ptr()),
        );
        attempt(
            "load a BPF program",
            syscall(libc::SYS_bpf, 0, params.as_ptr(), 120),
        );
        attempt(
            "use perf events",
            syscall(libc::SYS_perf_event_open, params.as_ptr(), 0, -1, -1, 0),
        );
        attempt("use userfaultfd", syscall(libc::SYS_userfaultfd, 0));
        attempt(
            "use the kernel keyring",
            syscall(libc::SYS_keyctl, 0, -3, 0),
        );
        attempt(
            "create shared memory",
            syscall(libc::SYS_shmget, 0, 4096, 0o600),
        );
        attempt("use a terminal", {
            // TIOCSTI types into a terminal. Any answer but "not permitted" counts.
            syscall(libc::SYS_ioctl, 0, libc::TIOCSTI, c"x".as_ptr())
        });
    }
    let started = std::process::Command::new("/bin/true").status();
    results.push((
        "run a program",
        started.err().map(|error| error.to_string()),
    ));
    results
}
