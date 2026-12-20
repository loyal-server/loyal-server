//! `loyal-server screenshot`: pictures of the app's landing page, light and dark,
//! for the card on the dashboard. Taken with the developer's own Chrome, since a
//! server has no browser.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use app_bundle::{MOST_SCREENSHOT, PNG, SCREENSHOTS};
use tokio::process::Command;

use crate::dev;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Names Chrome or Chromium, if it is not in a usual place.
const CHROME: &str = "CHROME";
/// How long one picture can take.
const TIME: Duration = Duration::from_secs(60);

fn chrome() -> Result<PathBuf> {
    if let Some(named) = std::env::var_os(CHROME).filter(|named| !named.is_empty()) {
        return Ok(named.into());
    }
    let places = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ];
    let names = ["google-chrome", "chromium", "chromium-browser"];
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = places
        .into_iter()
        .map(PathBuf::from)
        .chain(std::env::split_paths(&path).flat_map(|folder| names.map(|name| folder.join(name))));
    let mut found = found.filter(|path| path.is_file());
    found.next().ok_or_else(|| {
        format!(
            "taking pictures needs Chrome or Chromium. Install one, or set {CHROME} to its program"
        )
        .into()
    })
}

/// One picture of `url`, in a browser that has nothing stored. `scheme` is 0 for
/// dark and 1 for light.
async fn take(chrome: &Path, url: &str, scheme: u8, folder: &Path) -> Result<Vec<u8>> {
    let profile = folder.join(format!("profile-{scheme}"));
    let picture = folder.join(format!("{scheme}.png"));
    let mut command = Command::new(chrome);
    command
        .args(["--headless=new", "--disable-gpu", "--hide-scrollbars"])
        .args(["--no-first-run", "--window-size=1280,800"])
        // Lets the page's own timers and requests finish first.
        .args(["--virtual-time-budget=5000", "--timeout=20000"])
        .arg(format!("--blink-settings=preferredColorScheme={scheme}"))
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("--screenshot={}", picture.display()))
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(TIME, command.status())
        .await
        .map_err(|_| format!("{} took too long", chrome.display()))?
        .map_err(|error| format!("cannot run {}: {error}", chrome.display()))?;
    let bytes = std::fs::read(&picture)
        .map_err(|_| format!("{} took no picture ({status})", chrome.display()))?;
    if !bytes.starts_with(PNG) {
        return Err(format!("{} did not make a PNG", chrome.display()).into());
    }
    if bytes.len() > MOST_SCREENSHOT {
        return Err(format!(
            "the picture has more than {} MB, which is too much for the program",
            MOST_SCREENSHOT / 1024 / 1024
        )
        .into());
    }
    Ok(bytes)
}

pub async fn run(project: &Path, url: Option<String>) -> Result<()> {
    if !project.join("app.config.ts").is_file() {
        return Err(format!(
            "{} is not a project: it has no app.config.ts",
            project.display()
        )
        .into());
    }
    if let Some(url) = &url
        && !(url.starts_with("https://") || url.starts_with("http://"))
    {
        return Err("--url takes an address such as https://staging.my-app.example".into());
    }
    // Before anything starts, since this fails most.
    let chrome = chrome()?;
    let (running, url) = match url {
        Some(url) => (None, url),
        None => {
            println!("Starting the app with its seed, in a database of its own");
            let (running, port) = dev::serve_once(project).await?;
            (Some(running), format!("http://localhost:{port}/"))
        }
    };
    let folder = tempfile::tempdir()?;
    let taken = async {
        let light = take(&chrome, &url, 1, folder.path()).await?;
        let dark = take(&chrome, &url, 0, folder.path()).await?;
        Ok::<_, Box<dyn std::error::Error>>([("light.png", light), ("dark.png", dark)])
    }
    .await;
    if let Some(running) = running {
        running.stop().await;
    }
    // Both or neither, so that they show the same app.
    let taken = taken?;
    let target = project.join(SCREENSHOTS);
    std::fs::create_dir_all(&target)?;
    for (name, bytes) in taken {
        std::fs::write(target.join(name), bytes)?;
        println!("Wrote {}", target.join(name).display());
    }
    println!("They are part of the app from its next build");
    Ok(())
}
