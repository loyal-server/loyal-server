//! A memory limit the kernel enforces on each worker. Needs a cgroup that this
//! process may manage, such as a systemd service with `Delegate=yes`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Parent(PathBuf);

/// Removed on drop, once its processes are gone.
pub struct Group(PathBuf);

impl Parent {
    /// Moves this process into a child group, since only empty groups may hand
    /// out limits.
    pub fn claim() -> io::Result<Self> {
        let own = fs::read_to_string("/proc/self/cgroup")?;
        let own = own
            .trim()
            .strip_prefix("0::/")
            .ok_or(io::ErrorKind::Unsupported)?;
        let parent = Path::new("/sys/fs/cgroup").join(own);
        let server = parent.join("server");
        fs::create_dir_all(&server)?;
        fs::write(server.join("cgroup.procs"), "0")?;
        fs::write(parent.join("cgroup.subtree_control"), "+memory +pids")?;
        Ok(Self(parent))
    }

    pub fn group(&self, memory: u64) -> io::Result<Group> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = self
            .0
            .join(format!("worker-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&path)?;
        let group = Group(path);
        group.set("memory.max", &memory.to_string())?;
        group.set("memory.oom.group", "1")?;
        // Counts threads, so it needs room for V8's own.
        group.set("pids.max", "256")?;
        // Missing when the machine has no swap support.
        let _ = group.set("memory.swap.max", "0");
        Ok(group)
    }
}

impl Group {
    fn set(&self, file: &str, value: &str) -> io::Result<()> {
        fs::OpenOptions::new()
            .write(true)
            .open(self.0.join(file))?
            .write_all(value.as_bytes())
    }

    /// Writing "0" to this moves the writer into the group.
    pub fn entrance(&self) -> io::Result<fs::File> {
        fs::OpenOptions::new()
            .write(true)
            .open(self.0.join("cgroup.procs"))
    }

    pub fn ran_out_of_memory(&self) -> bool {
        let events = fs::read_to_string(self.0.join("memory.events")).unwrap_or_default();
        events.lines().any(|line| {
            line.strip_prefix("oom_kill ")
                .is_some_and(|count| count != "0")
        })
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}
