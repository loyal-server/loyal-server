//! `my-app systemd` prints a unit that runs the app as a service of its own: a
//! user of its own, the data folder in /var/lib, secrets in /etc, the memory
//! limit of workers, and what hardening systemd offers that the server allows.

use std::fmt::Write;
use std::net::IpAddr;
use std::path::Path;

/// For each worker, unless the operator chooses. Enough for V8 and the calls of
/// one worker, and far from what a runaway loop takes.
pub const WORKER_MEMORY_MB: u64 = 512;

/// The exit code of a server that refuses to start until something changes:
/// `EX_CONFIG`. Restarting would only refuse again.
pub const REFUSED: u8 = 78;

pub struct Service<'a> {
    pub app: &'a str,
    pub version: &'a str,
    /// Of the service, its user and its folders.
    pub name: &'a str,
    pub program: &'a Path,
    pub host: IpAddr,
    pub port: u16,
    pub workers: Option<usize>,
    pub calls_per_worker: usize,
    pub worker_memory: u64,
}

/// What Linux allows as a user name, from the app's name.
pub fn name(app: &str) -> String {
    let mut name: String = app
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '_' | '-') => c,
            _ => '-',
        })
        .collect();
    if !name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
        name.insert_str(0, "app-");
    }
    name.truncate(32);
    name
}

/// Whether `name` can be a user, a unit and a folder.
pub fn is_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-');
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && name.chars().all(allowed)
}

/// Systemd splits command lines at spaces and reads `%` and `$` itself.
fn argument(text: &str) -> String {
    let text = text.replace('%', "%%").replace('$', "$$");
    if text.is_empty()
        || text.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
    {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        text
    }
}

/// For the shell, in the comments that say what to run.
fn shell_word(text: &str) -> String {
    let plain =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | ':' | '=' | ',');
    if !text.is_empty() && text.chars().all(plain) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Services cannot run programs from there, with this unit's hardening.
pub fn is_hidden(program: &Path) -> bool {
    ["/home/", "/root/", "/tmp/", "/var/tmp/", "/run/user/"]
        .iter()
        .any(|folder| program.starts_with(folder))
}

impl Service<'_> {
    pub fn unit(&self) -> String {
        let Self {
            app, version, name, ..
        } = self;
        let program = self.program.display().to_string();
        let shown = shell_word(&program);
        // The command that prints this unit again, with the options that are not
        // the defaults.
        let mut made = format!("{shown} systemd");
        if *name != self::name(app) {
            write!(made, " --name {name}").expect("writes to a string");
        }
        if self.host != IpAddr::from([127, 0, 0, 1]) {
            write!(made, " --host {}", self.host).expect("writes to a string");
        }
        if self.port != 3000 {
            write!(made, " --port {}", self.port).expect("writes to a string");
        }
        if let Some(workers) = self.workers {
            write!(made, " --workers {workers}").expect("writes to a string");
        }
        if self.calls_per_worker != 16 {
            write!(made, " --calls-per-worker {}", self.calls_per_worker)
                .expect("writes to a string");
        }
        if self.worker_memory != WORKER_MEMORY_MB {
            write!(made, " --worker-memory {}", self.worker_memory).expect("writes to a string");
        }
        let description = if *name == self::name(app) {
            app.to_string()
        } else {
            format!("{app} ({name})")
        };
        let data = format!("/var/lib/{name}");
        let mut start = format!(
            "{} serve --host {} --port {} --worker-memory {}",
            argument(&program),
            self.host,
            self.port,
            self.worker_memory
        );
        if let Some(workers) = self.workers {
            write!(start, " --workers {workers}").expect("writes to a string");
        }
        if self.calls_per_worker != 16 {
            write!(start, " --calls-per-worker {}", self.calls_per_worker)
                .expect("writes to a string");
        }
        // Only ports below 1024 need a capability.
        let capabilities = match self.port {
            0..1024 => {
                "AmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE"
            }
            _ => "CapabilityBoundingSet=",
        };
        format!(
            "\
# {app} {version}, as a systemd service. Made by `{made}`. To install it:
#
#   sudo useradd --system --home-dir {data} --shell /usr/sbin/nologin {name}
#   {made} | sudo tee /etc/systemd/system/{name}.service
#   sudo install -d -m 700 /etc/{name}
#   sudo install -m 600 /dev/null /etc/{name}/env
#   sudo systemctl daemon-reload
#   sudo systemctl enable --now {name}
#
# Environment values, such as PUBLIC_URL and SMTP_URL, go in /etc/{name}/env,
# one NAME=value on each line. Then: sudo systemctl restart {name}
#
# The log:         journalctl -u {name}
# The dashboard:   ssh -L 3001:localhost:3001 THIS-SERVER, then http://localhost:3001
# Commands, as the service runs, with its environment values:
#   sudo systemd-run --quiet --pipe --wait --collect --uid={name} --gid={name} \\
#     -p EnvironmentFile=/etc/{name}/env -E DATA_DIR={data} {shown} users
# A new version:   sudo install -m 755 NEW-PROGRAM {shown} (cp cannot replace
#                  a program that runs), run the command above with check instead
#                  of users, then: sudo systemctl restart {name}

[Unit]
Description={description}
Wants=network-online.target
After=network-online.target

[Service]
Type=exec
User={name}
Group={name}
ExecStart={start}
Environment=DATA_DIR={data}
EnvironmentFile=-/etc/{name}/env
StateDirectory={name}
StateDirectoryMode=0700
UMask=0077
Restart=on-failure
RestartSec=5
# A refusal to start, until a value or the database changes.
RestartPreventExitStatus={REFUSED}
LimitNOFILE=65536
# The server limits the memory of each worker, in cgroups of its own.
Delegate=yes

# Nothing that the server does not need.
{capabilities}
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectClock=yes
ProtectHostname=yes
ProtectProc=invisible
ProcSubset=pid
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
RemoveIPC=yes
SystemCallArchitectures=native
# Workers lock themselves down with the calls of @sandbox, and filter more.
SystemCallFilter=@system-service @sandbox
SystemCallFilter=~@privileged
SystemCallErrorNumber=EPERM
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX

[Install]
WantedBy=multi-user.target
"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(program: &Path) -> Service<'_> {
        Service {
            app: "Shop.EU",
            version: "1.2.0",
            name: "shop-eu",
            program,
            host: "127.0.0.1".parse().unwrap(),
            port: 3000,
            workers: None,
            calls_per_worker: 16,
            worker_memory: WORKER_MEMORY_MB,
        }
    }

    #[test]
    fn names_are_what_linux_allows() {
        assert_eq!(name("orders"), "orders");
        assert_eq!(name("Shop.EU"), "shop-eu");
        assert_eq!(name("2fa"), "app-2fa");
        assert_eq!(name(&"a".repeat(64)).len(), 32);
        for app in ["orders", "Shop.EU", "2fa", "_x", "a.b-c_d"] {
            assert!(is_name(&name(app)), "{app}");
        }
        for wrong in ["", "Shop", "2fa", "a.b", "a b", &"a".repeat(33)] {
            assert!(!is_name(wrong), "{wrong}");
        }
    }

    #[test]
    fn the_unit_runs_the_program_where_it_is() {
        let unit = service(Path::new("/opt/shop/shop")).unit();
        assert!(
            unit.starts_with("# Shop.EU 1.2.0, as a systemd service."),
            "{unit}"
        );
        let line = |name: &str| {
            let found = unit
                .lines()
                .find(|line| line.starts_with(&format!("{name}=")));
            found.map(|line| line[name.len() + 1..].to_string())
        };
        assert_eq!(
            line("ExecStart").unwrap(),
            "/opt/shop/shop serve --host 127.0.0.1 --port 3000 --worker-memory 512"
        );
        assert!(
            unit.contains("\n#   /opt/shop/shop systemd | sudo tee "),
            "{unit}"
        );
        assert_eq!(line("Description").unwrap(), "Shop.EU");
        assert!(unit.contains("\n#   sudo systemd-run --quiet --pipe --wait --collect --uid=shop-eu --gid=shop-eu \\\n#     -p EnvironmentFile=/etc/shop-eu/env -E DATA_DIR=/var/lib/shop-eu /opt/shop/shop users\n"), "{unit}");
        assert_eq!(line("User").unwrap(), "shop-eu");
        assert_eq!(line("Environment").unwrap(), "DATA_DIR=/var/lib/shop-eu");
        assert_eq!(line("Delegate").unwrap(), "yes");
        assert_eq!(line("RestartPreventExitStatus").unwrap(), "78");
        assert_eq!(line("CapabilityBoundingSet").unwrap(), "");
        assert_eq!(line("AmbientCapabilities"), None);
        // V8 writes machine code, and cgroups must stay writable.
        assert_eq!(line("MemoryDenyWriteExecute"), None);
        assert_eq!(line("ProtectControlGroups"), None);
    }

    #[test]
    fn a_second_service_is_made_again_with_its_name() {
        let mut service = service(Path::new("/opt/shop-staging/shop"));
        service.name = "shop-staging";
        service.port = 4100;
        let unit = service.unit();
        assert!(
            unit.starts_with("# Shop.EU 1.2.0, as a systemd service. Made by `/opt/shop-staging/shop systemd --name shop-staging --port 4100`."),
            "{unit}"
        );
        assert!(unit.contains("\n#   /opt/shop-staging/shop systemd --name shop-staging --port 4100 | sudo tee /etc/systemd/system/shop-staging.service\n"));
        assert!(unit.contains("\nDescription=Shop.EU (shop-staging)\n"));
    }

    #[test]
    fn options_and_odd_paths_are_kept() {
        let program = Path::new("/srv/my apps/50%/shop$1");
        let mut service = service(program);
        service.port = 443;
        service.host = "0.0.0.0".parse().unwrap();
        service.workers = Some(2);
        service.calls_per_worker = 4;
        service.worker_memory = 300;
        let unit = service.unit();
        assert!(
            unit.contains("\nExecStart=\"/srv/my apps/50%%/shop$$1\" serve --host 0.0.0.0 --port 443 --worker-memory 300 --workers 2 --calls-per-worker 4\n"),
            "{unit}"
        );
        assert!(unit.contains("\nAmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE\n"));
        assert!(
            unit.contains("\n#   '/srv/my apps/50%/shop$1' systemd --host 0.0.0.0 --port 443 --workers 2 --calls-per-worker 4 --worker-memory 300 | sudo tee /etc/systemd/system/shop-eu.service\n"),
            "{unit}"
        );
        assert!(is_hidden(Path::new("/home/rob/shop")));
        assert!(!is_hidden(Path::new("/opt/shop/shop")));
    }
}
