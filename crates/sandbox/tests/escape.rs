//! Tries forbidden actions from a locked-down process, as code that has escaped
//! V8 would.
#![allow(
    unsafe_code,
    reason = "attackers do not go through the standard library"
)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::UnixStream;
use std::process::Command;

use sandbox::Handover;

#[cfg(target_os = "linux")]
#[path = "linux/calls.rs"]
mod calls;

/// What succeeded, one action on each line.
fn attempt() -> Vec<&'static str> {
    let mut worked = Vec::new();
    let mut check = |name, ok: bool| {
        if ok {
            worked.push(name);
        }
    };
    check("read a file", std::fs::read("/etc/passwd").is_ok());
    check("list a folder", std::fs::read_dir("/").is_ok());
    check("find a file", std::fs::metadata("/etc/passwd").is_ok());
    let file = std::env::temp_dir().join(format!("sandbox-{}", std::process::id()));
    check("write a file", std::fs::write(&file, "").is_ok());
    let _ = std::fs::remove_file(&file);
    check("run a program", Command::new("/bin/ls").output().is_ok());
    check("listen on a port", TcpListener::bind("127.0.0.1:0").is_ok());
    check("open a UDP port", UdpSocket::bind("127.0.0.1:0").is_ok());
    let refused = |error: std::io::Error| error.kind() == std::io::ErrorKind::ConnectionRefused;
    // Being refused means that the attempt reached the network.
    let connected = TcpStream::connect("127.0.0.1:9");
    check("connect over TCP", connected.map_or_else(refused, |_| true));
    worked
}

/// Starts this test program again, with or without the lock.
fn child(name: &str) -> Vec<String> {
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let handover = Handover {
        files: vec![std::fs::File::open("/etc/hosts").unwrap()],
        sockets: vec![theirs],
        #[cfg(target_os = "linux")]
        group: None,
    };
    let mut command = sandbox::command(&[name], handover).unwrap();
    let output = command.output().unwrap();
    // Closes our copy of the other end.
    drop(command);
    let mut text = String::new();
    ours.read_to_string(&mut text).unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    let text = text.strip_suffix("end\n");
    let text = text.unwrap_or_else(|| panic!("{:?}: {error}", output.status));
    text.lines().map(String::from).collect()
}

fn report(lock: bool, given: &str) {
    let (mut files, mut sockets) = sandbox::received(given, 1).unwrap();
    let mut worked: Vec<&str> = Vec::new();
    if std::env::vars().next().is_some() {
        worked.push("see the environment");
    }
    let mut text = String::new();
    files[0].read_to_string(&mut text).unwrap();
    assert!(!text.is_empty());
    drop(files);
    if lock {
        sandbox::lock_down().unwrap();
    }
    worked.extend(attempt());
    #[cfg(target_os = "linux")]
    worked.extend(calls::attempt());
    let mut socket = sockets.pop().unwrap();
    for name in worked {
        writeln!(socket, "{name}").unwrap();
    }
    socket.write_all(b"end\n").unwrap();
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match &arguments[..] {
        [name, given] if name == "locked" => return report(true, given),
        [name, given] if name == "open" => return report(false, given),
        _ => {}
    }
    assert_eq!(child("locked"), [""; 0]);
    // Otherwise the attempts above could have failed for another reason.
    let worked = child("open");
    for name in [
        "read a file",
        "list a folder",
        "find a file",
        "write a file",
        "run a program",
        "listen on a port",
        "open a UDP port",
        "connect over TCP",
    ] {
        assert!(worked.iter().any(|worked| worked == name), "{name}");
    }
    println!(
        "nothing escaped; without the lock, {} attempts worked",
        worked.len()
    );
}
