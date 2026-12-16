//! Small projects written to a temporary folder, with made-up packages.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};
use spike_bundler::{File, client, endpoints};
use spike_engine::Engine;

struct Project(PathBuf);

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let id = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder =
            std::env::temp_dir().join(format!("spike-bundler-{}-{id}", std::process::id()));
        for (name, text) in files {
            let file = folder.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        Self(folder)
    }

    async fn fails(&self) -> String {
        endpoints(&self.0).await.err().expect("should not build")
    }

    async fn run(&self, name: &str) -> Result<Value, String> {
        let files = endpoints(&self.0).await?;
        let mut engine = Engine::load(&text(&files, "endpoints.js"), None)
            .await
            .map_err(|error| error.to_string())?;
        let input = json!({ "name": name, "input": null });
        engine.call(&input).await.map_err(|error| error.to_string())
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(files: &[File], name: &str) -> String {
    let file = files.iter().find(|file| file.name == name).unwrap();
    String::from_utf8(file.bytes.clone()).unwrap()
}

const USES_A: &str = "import { a } from 'a';
    export default { name: 'x', handler: () => a() };";

#[tokio::test]
async fn a_package_that_needs_node_is_named_with_the_path_to_it() {
    let project = Project::new(&[
        (
            "endpoints/x.ts",
            "import '../lib/files'; export default { name: 'x', handler: () => 1 };",
        ),
        ("lib/files.ts", "import { a } from 'a'; a();"),
        (
            "node_modules/a/index.js",
            "export { read as a } from '@b/reader';",
        ),
        (
            "node_modules/@b/reader/index.js",
            "import { readFileSync } from 'fs'; export const read = () => readFileSync('/etc/passwd');",
        ),
    ]);
    assert_eq!(
        project.fails().await,
        "The package \"@b/reader\" needs \"fs\", which endpoints cannot use.
  endpoints/x.ts
  > lib/files.ts
  > node_modules/a/index.js
  > node_modules/@b/reader/index.js"
    );
}

#[tokio::test]
async fn every_way_to_ask_for_node_is_refused() {
    for code in [
        "import 'node:fs/promises';",
        "export * from 'child_process';",
        "const fs = require('fs'); fs.readFileSync('x');",
        "const fs = await import('fs'); fs.readFileSync('x');",
        "const addon = require('./addon.node'); addon.run();",
    ] {
        let source = format!("{code} export const a = () => 1;");
        let project = Project::new(&[
            ("endpoints/x.ts", USES_A),
            ("node_modules/a/package.json", r#"{ "main": "index.js" }"#),
            ("node_modules/a/index.js", &source),
        ]);
        let error = project.fails().await;
        assert!(
            error.starts_with("The package \"a\" needs"),
            "{code}\n{error}"
        );
    }
}

#[tokio::test]
async fn an_installed_package_may_share_a_name_with_node() {
    let project = Project::new(&[
        ("endpoints/x.ts", USES_A),
        (
            "node_modules/a/index.js",
            "import { on } from 'events'; export const a = on;",
        ),
        (
            "node_modules/events/index.js",
            "export const on = () => 'from npm';",
        ),
    ]);
    assert_eq!(project.run("x").await.unwrap(), "from npm");
}

#[tokio::test]
async fn old_and_new_package_formats_run_in_the_engine() {
    let project = Project::new(&[
        ("endpoints/x.ts", USES_A),
        (
            "node_modules/a/package.json",
            r#"{ "exports": { "node": "./node.js", "default": "./main.mjs" } }"#,
        ),
        ("node_modules/a/node.js", "module.exports = require('fs');"),
        (
            "node_modules/a/main.mjs",
            "import old from 'old'; export const a = () => [old.kind, process.env.NODE_ENV];",
        ),
        ("node_modules/old/package.json", r#"{ "main": "lib.js" }"#),
        ("node_modules/old/lib.js", "exports.kind = 'commonjs';"),
    ]);
    assert_eq!(
        project.run("x").await.unwrap(),
        json!(["commonjs", "production"])
    );
}

#[tokio::test]
async fn mistakes_name_the_file() {
    for (code, reason) in [
        ("export default {", "x.ts"),
        (
            "import { a } from 'missing'; export default { name: 'x', handler: a };",
            "missing",
        ),
        (
            "import { a } from '../lib/gone'; export default { name: 'x', handler: a };",
            "../lib/gone",
        ),
    ] {
        let error = Project::new(&[("endpoints/x.ts", code)]).fails().await;
        assert!(
            error.contains(reason) && error.contains("x.ts"),
            "{code}\n{error}"
        );
    }
}

/// The same project gives the same bytes, also in another folder.
#[tokio::test]
async fn builds_are_repeatable() {
    let files = [
        ("endpoints/x.ts", USES_A),
        (
            "endpoints/y.ts",
            "export default { name: 'y', handler: () => 2 };",
        ),
        ("node_modules/a/index.js", "export const a = () => 1;"),
        (
            "client/main.tsx",
            "import s from './a.module.css'; import './b.css'; document.title = s.x;",
        ),
        ("client/a.module.css", ".x { color: red }"),
        ("client/b.css", "p { margin: 0px }"),
    ];
    let mut builds = Vec::new();
    for _ in 0..3 {
        let project = Project::new(&files);
        let mut build = endpoints(&project.0).await.unwrap();
        build.extend(client(&project.0).await.unwrap());
        let build: Vec<_> = build
            .into_iter()
            .map(|file| (file.name, file.bytes))
            .collect();
        builds.push(build);
    }
    for build in &builds[1..] {
        for (a, b) in build.iter().zip(&builds[0]) {
            assert_eq!(a.0, b.0);
            assert!(a.1 == b.1, "{} differs", a.0);
        }
    }
}

#[tokio::test]
async fn style_sheets_keep_their_order_and_class_names_match() {
    let project = Project::new(&[
        (
            "client/main.tsx",
            "import './z.css'; import './part'; import './a.css';",
        ),
        (
            "client/part.ts",
            "import s from './m.module.css'; document.title = s.x;",
        ),
        ("client/z.css", ".z { top: 1px }"),
        ("client/m.module.css", ".x { top: 2px }"),
        ("client/a.css", ".a { top: 3px }"),
    ]);
    let files = client(&project.0).await.unwrap();
    let css = text(&files, "style.css");
    let at = |part: &str| css.find(part).unwrap();
    assert!(
        at("top:1px") < at("top:2px") && at("top:2px") < at("top:3px"),
        "{css}"
    );
    let class = css
        .split(['.', '{'])
        .find(|part| part.ends_with("_x"))
        .unwrap();
    let script = files
        .iter()
        .find(|file| file.name.ends_with(".js"))
        .unwrap();
    assert!(String::from_utf8_lossy(&script.bytes).contains(class));

    std::fs::write(project.0.join("client/a.css"), ".a { top: }}").unwrap();
    let error = client(&project.0).await.err().unwrap();
    assert!(error.contains("client/a.css"), "{error}");
}

/// An error inside the engine can be traced to a line of TypeScript.
#[tokio::test]
async fn errors_lead_back_to_the_source() {
    let project = Project::new(&[(
        "endpoints/x.ts",
        "interface Removed { a: number }\n\nexport default {\n  name: 'x',\n  handler(): string {\n    return new Error('here').stack!;\n  },\n};",
    )]);
    let stack = project.run("x").await.unwrap();
    let stack = stack.as_str().unwrap();
    let place = stack.split("app:///endpoint.js:").nth(1).unwrap();
    let mut numbers = place.split(|c: char| !c.is_ascii_digit());
    let mut number = || numbers.next().unwrap().parse::<u32>().unwrap() - 1;
    let (line, column) = (number(), number());

    let files = endpoints(&project.0).await.unwrap();
    let map = text(&files, "endpoints.js.map");
    let map = oxc_sourcemap::SourceMap::from_json_string(&map).unwrap();
    let table = map.generate_lookup_table();
    let token = map.lookup_source_view_token(&table, line, column).unwrap();
    assert!(token.get_source().unwrap().ends_with("endpoints/x.ts"));
    assert_eq!(token.get_src_line() + 1, 6);
}
