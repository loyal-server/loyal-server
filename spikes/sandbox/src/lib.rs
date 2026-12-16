//! Spike D: restricts a worker process before any app code loads.
//!
//! Two independent layers. Landlock removes files and TCP. seccomp removes every
//! system call the worker has no use for. Either can fail without losing both.

#[cfg(target_os = "linux")]
pub mod cgroup;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub mod probe;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Level {
    None,
    /// One layer alone, to see what each one covers.
    Landlock,
    Seccomp,
    #[default]
    Full,
}

impl Level {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "none" => Self::None,
            "landlock" => Self::Landlock,
            "seccomp" => Self::Seccomp,
            "full" => Self::Full,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Landlock => "landlock",
            Self::Seccomp => "seccomp",
            Self::Full => "full",
        }
    }
}

/// Cannot be undone. Call with a single thread running, because both layers
/// apply to the calling thread and those it starts later.
pub fn lock_down(level: Level) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    return linux::lock_down(level);
    #[cfg(target_os = "macos")]
    match level {
        Level::None => Ok(()),
        Level::Full => macos::lock_down(),
        _ => Err("macOS has only one layer".into()),
    }
}
