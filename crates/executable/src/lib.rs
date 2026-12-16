//! A finished app is one file: a prebuilt runtime with the app's bundle in a
//! section of its own. Attaching needs no compiler, and works for other systems
//! than the one it runs on.

use std::fmt;
use std::io::Write;
use std::str::FromStr;

use app_bundle::Bundle;
use bytes::Bytes;
use memchr::memmem;

/// Where the bundle is. macOS allows 16 characters.
const SECTION: &str = "script_server";

/// The systems that apps can run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    LinuxX64,
    LinuxArm64,
    MacosArm64,
}

impl Target {
    pub const ALL: [Self; 3] = [Self::LinuxX64, Self::LinuxArm64, Self::MacosArm64];

    /// The system this program runs on, if apps can run there.
    pub fn own() -> Option<Self> {
        OWN.parse().ok()
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::LinuxX64 => "linux-x64",
            Self::LinuxArm64 => "linux-arm64",
            Self::MacosArm64 => "macos-arm64",
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Target {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        let found = Self::ALL.into_iter().find(|target| target.name() == name);
        found.ok_or_else(|| format!("use one of {}", Self::ALL.map(Self::name).join(", ")))
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
macro_rules! own {
    () => {
        "linux-x64"
    };
}
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
macro_rules! own {
    () => {
        "linux-arm64"
    };
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
macro_rules! own {
    () => {
        "macos-arm64"
    };
}
#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "aarch64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
macro_rules! own {
    () => {
        "unsupported"
    };
}
const OWN: &str = own!();

/// The runtime contains this, so that its version and system can be read from
/// the file. It may be for another system, so running it is no option.
pub const NOTE: &str = concat!(
    "\0script-server runtime ",
    env!("CARGO_PKG_VERSION"),
    " for ",
    own!(),
    "\0"
);

/// The app attached to the running program, if there is one. Nothing is copied:
/// the system reads parts of the file when they are first used.
pub fn attached() -> Result<Option<Bundle>, String> {
    let section = libsui::find_section(SECTION).map_err(|error| error.to_string())?;
    let bundle = section
        .map(|bytes| Bundle::open(Bytes::from_static(bytes)))
        .transpose();
    bundle.map_err(|error| error.to_string())
}

/// The app in a program, which may be for another system.
pub fn find(program: &Bytes) -> Option<Bundle> {
    // The runtime's own code contains the marker too, but not a bundle after it.
    memmem::find_iter(program, app_bundle::MAGIC)
        .find_map(|start| Bundle::open(program.slice(start..)).ok())
}

fn check(runtime: &Bytes, target: Target) -> Result<(), String> {
    let expected = format!(
        "\0script-server runtime {} for {target}\0",
        env!("CARGO_PKG_VERSION")
    );
    if memmem::find(runtime, expected.as_bytes()).is_none() {
        return Err(match note(runtime) {
            Some(found) => format!(
                "it is the {found}, but this needs {}",
                expected.trim_matches('\0')
            ),
            None => "it is not a script-server runtime".into(),
        });
    }
    // macOS would accept the signature of such a program, but not start it.
    if find(runtime).is_some() {
        return Err("it already has an app attached".into());
    }
    Ok(())
}

/// The note in a runtime of any version and system.
fn note(runtime: &[u8]) -> Option<&str> {
    memmem::find_iter(runtime, b"\0script-server runtime ").find_map(|start| {
        let text = &runtime[start + 1..];
        let end = text.iter().take(100).position(|byte| *byte == 0)?;
        let text = std::str::from_utf8(&text[..end]).ok()?;
        text.contains(" for ").then_some(text)
    })
}

/// Writes a program that consists of `runtime` and `bundle`. The same input
/// gives the same program on any system.
pub fn attach(
    runtime: Vec<u8>,
    bundle: Vec<u8>,
    target: Target,
    mut output: impl Write,
) -> Result<(), String> {
    let runtime = Bytes::from(runtime);
    check(&runtime, target)?;
    let result = match target {
        Target::LinuxX64 | Target::LinuxArm64 => {
            libsui::Elf::new(&runtime).append(SECTION, &bundle, &mut output)
        }
        // Also signs it, without a real identity. macOS starts nothing unsigned.
        Target::MacosArm64 => libsui::Macho::from(runtime.into())
            .and_then(|program| program.write_section(SECTION, bundle))
            .and_then(|program| program.build_and_sign(&mut output)),
    };
    result.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_runtime_is_accepted() {
        let target = Target::LinuxX64;
        let version = env!("CARGO_PKG_VERSION");
        let check = |text: &str| check(&Bytes::copy_from_slice(text.as_bytes()), target);
        let right = format!("ELF\0script-server runtime {version} for linux-x64\0...");
        assert_eq!(check(&right), Ok(()));
        for (wrong, error) in [
            (right.replace("x64", "arm64"), "for linux-arm64, but"),
            (right.replace(version, "9.9.9"), "runtime 9.9.9 for"),
            ("ELF".into(), "not a script-server runtime"),
            (
                "\0script-server runtime ".into(),
                "not a script-server runtime",
            ),
        ] {
            let found = check(&wrong).unwrap_err();
            assert!(found.contains(error), "{found}");
        }
        let mut twice = right.into_bytes();
        twice.extend(app_bundle::pack(&Default::default()).unwrap());
        let found = super::check(&twice.into(), target).unwrap_err();
        assert!(found.contains("already has an app"), "{found}");
    }
}
