//! Attaches an app to a prebuilt runtime. Never runs the runtime, which may be
//! for another system.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use spike_executable::{BUNDLE, SECTION, SNAPSHOT, contains_app, pack};

const USAGE: &str =
    "usage: spike-attach <runtime> <runtime's snapshot> <endpoints.js> <static folder> <output>";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [runtime, snapshot, bundle, folder, output] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let mut files = BTreeMap::new();
    add_folder(Path::new(folder), "static", &mut files)?;
    files.insert(SNAPSHOT.into(), fs::read(snapshot)?);
    files.insert(BUNDLE.into(), fs::read(bundle)?);
    let output = Path::new(output);
    let name = output.file_name().ok_or(USAGE)?.to_string_lossy();
    let app = pack(&name, files)?;

    let runtime = fs::read(runtime)?;
    if contains_app(&runtime) {
        return Err("this runtime already has an app attached".into());
    }
    // A new file each time. macOS remembers signatures by file, and kills a
    // program whose file was changed in place.
    let temporary = output.with_extension("partial");
    let mut file = fs::File::create(&temporary)?;
    if libsui::utils::is_elf(&runtime) {
        libsui::Elf::new(&runtime).append(SECTION, &app, &mut file)?;
    } else if libsui::utils::is_macho(&runtime) {
        libsui::Macho::from(runtime)?
            .write_section(SECTION, app)?
            .build_and_sign(&mut file)?;
    } else {
        return Err("the runtime is for an unknown system".into());
    }
    file.flush()?;
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(temporary, output)?;
    Ok(())
}

fn add_folder(
    folder: &Path,
    name: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = format!("{name}/{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            add_folder(&entry.path(), &name, files)?;
        } else {
            files.insert(name, fs::read(entry.path())?);
        }
    }
    Ok(())
}
