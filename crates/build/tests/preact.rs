//! The built-in Preact: its files are the ones that `preact/fetch.sh` put there,
//! and builds use them only for projects without their own.
//! After fetching other versions: `UPDATE_PREACT=1 cargo test -p app-build --test preact`

mod common;

use std::path::Path;

use common::{Project, find};
use sha2::{Digest, Sha256};

const PAGE: &str = "<!doctype html><html><head><title>x</title></head><body><script type=\"module\" src=\"./main.ts\"></script></body></html>";

/// Each file with its hash, the paths in order.
fn list(folder: &Path, below: &Path, found: &mut Vec<String>) {
    let mut entries: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            list(&path, below, found);
            continue;
        }
        let hash = Sha256::digest(std::fs::read(&path).unwrap());
        let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        let name = path.strip_prefix(below).unwrap().display();
        found.push(format!("{hash}  {name}\n"));
    }
}

#[test]
fn the_built_in_files_are_those_that_were_fetched() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("preact");
    let files = folder.join("files");
    let mut found = Vec::new();
    list(&files, &files, &mut found);
    let found = found.concat();
    let kept = folder.join("files.sha256");
    if std::env::var_os("UPDATE_PREACT").is_some() {
        std::fs::write(kept, found).unwrap();
        return;
    }
    let listed = std::fs::read_to_string(kept).unwrap_or_default();
    assert_eq!(
        found, listed,
        "preact/files was changed by hand, or not listed"
    );
}

/// The script that a page with this code gets.
async fn script(project: &Project, code: &str) -> String {
    project.write("client/index.html", PAGE);
    project.write("client/main.ts", code);
    let files = project.files().await;
    find(&files, "client/_app/", ".js").1.to_string()
}

fn install(project: &Project, name: &str, code: &str) {
    let package = format!(
        r#"{{ "name": "{name}", "version": "1.0.0", "main": "index.js", "type": "module" }}"#
    );
    project.write(&format!("node_modules/{name}/package.json"), &package);
    project.write(&format!("node_modules/{name}/index.js"), code);
}

#[tokio::test]
async fn pages_get_preact_without_installing_it() {
    let project = Project::new(&[]);
    let code = script(
        &project,
        "import { h, render } from 'preact';
         import { useState } from 'preact/hooks';
         import { jsx } from 'preact/jsx-runtime';
         import { jsxDEV } from 'preact/jsx-dev-runtime';
         import { signal } from '@preact/signals';
         import { batch } from '@preact/signals-core';
         console.log(h, render, useState, jsx, jsxDEV, signal, batch);",
    )
    .await;
    assert!(code.len() > 10_000 && code.len() < 40_000, "{}", code.len());
    assert!(!code.contains("sourceMappingURL=preact"), "{code}");
    // A page that imports none of it gets none of it.
    let without = script(&project, "console.log('plain')").await;
    assert!(without.len() < 200, "{without}");
}

#[tokio::test]
async fn a_projects_own_copy_wins() {
    let project = Project::new(&[]);
    install(
        &project,
        "preact",
        "export const render = () => 'OWN PREACT';",
    );
    let code = script(
        &project,
        "import { render } from 'preact'; console.log(render());",
    )
    .await;
    assert!(code.contains("OWN PREACT") && code.len() < 200, "{code}");

    // What is built in uses the project's Preact, so that there is one.
    let own = "export const Component = 'OWN', Fragment = 0, options = {}, h = 1, createElement = 2, isValidElement = 3;";
    install(&project, "preact", own);
    project.write(
        "node_modules/preact/package.json",
        r#"{ "name": "preact", "type": "module", "exports": { ".": "./index.js", "./hooks": "./hooks.js" } }"#,
    );
    let hooks =
        "export const useMemo = 'OWN HOOKS', useRef = 1, useEffect = 2, useLayoutEffect = 3;";
    project.write("node_modules/preact/hooks.js", hooks);
    let code = script(
        &project,
        "import { signal, useSignal } from '@preact/signals'; console.log(signal, useSignal);",
    )
    .await;
    assert!(
        code.contains("OWN HOOKS") && code.contains("`OWN`.prototype"),
        "{code}"
    );
}

#[test]
fn the_guide_names_the_versions_that_are_built_in() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fetch = std::fs::read_to_string(root.join("preact/fetch.sh")).unwrap();
    let guide = std::fs::read_to_string(root.join("../../docs/client.md")).unwrap();
    let mut found = 0;
    for line in fetch.lines().filter(|line| line.starts_with("fetch ")) {
        let mut words = line.split_whitespace().skip(1);
        let (name, version) = (words.next().unwrap(), words.next().unwrap());
        let row = guide.lines().find(|row| row.contains(&format!("`{name}`")));
        assert!(
            row.is_some_and(|row| row.contains(version)),
            "{name} {version}"
        );
        found += 1;
    }
    assert_eq!(found, 3);
}
