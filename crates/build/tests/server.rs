mod common;

use app_bundle::{AUTH_STYLE, SERVER, SERVER_MAP};
use common::{Project, find};

const USES_A: &str = "import { a } from 'a'; export default { name: 'x', handler: () => a() };";

#[tokio::test]
async fn config_and_endpoints_become_one_module() {
    let project = Project::new(&[
        (
            "endpoints/b.ts",
            "import { shared } from '../lib/s'; export default { n: 'B-END' + shared };",
        ),
        (
            "endpoints/admin/a.js",
            "import { defineEndpoint } from 'loyal-server'; export default defineEndpoint({ n: 'A-END' });",
        ),
        ("endpoints/a.test.ts", "export default 'TEST';"),
        ("endpoints/types.d.ts", "declare const x: 'TYPES';"),
        ("endpoints/notes.md", "NOTES"),
        ("seed.ts", "export default 'SEED';"),
        ("lib/s.ts", "export const shared: string = 'SHARED';"),
    ]);
    let files = project.files().await;
    assert_eq!(files.keys().collect::<Vec<_>>(), [SERVER, SERVER_MAP]);
    let code = find(&files, SERVER, ".js").1;
    for part in [
        "A-END",
        "B-END",
        "SHARED",
        "name: \"test\"",
        "endpoints/admin/a.js\"",
    ] {
        assert!(code.contains(part), "{part}\n{code}");
    }
    for part in ["TEST", "TYPES", "NOTES", "SEED", "import "] {
        assert!(!code.contains(part), "{part}\n{code}");
    }
    assert!(
        code.find("admin/a.js\"") < code.find("endpoints/b.ts\""),
        "{code}"
    );
}

#[tokio::test]
async fn the_look_of_sign_in_pages_is_included() {
    let files = Project::new(&[("auth.css", "a {}")]).files().await;
    assert_eq!(files[AUTH_STYLE], b"a {}");
    let large = "/**/".repeat(30_000);
    let problems = Project::new(&[("auth.css", &large)]).problems().await;
    assert!(
        problems.contains("auth.css: must be text of at most 100 kB"),
        "{problems}"
    );
}

#[tokio::test]
async fn pictures_of_the_app_are_included() {
    let png = "\u{89}PNG";
    let project = Project::new(&[("screenshots/other.png", png)]);
    let files = project.files().await;
    assert!(!files.keys().any(|name| name.starts_with("screenshots/")));
    std::fs::create_dir_all(project.0.join("screenshots")).unwrap();
    let picture = [app_bundle::PNG, b"rest"].concat();
    std::fs::write(project.0.join("screenshots/light.png"), &picture).unwrap();
    let files = project.files().await;
    assert_eq!(files["screenshots/light.png"], picture);
    let large = [app_bundle::PNG, &vec![0; app_bundle::MOST_SCREENSHOT]].concat();
    for wrong in [b"<svg/>".to_vec(), large] {
        std::fs::write(project.0.join("screenshots/dark.png"), wrong).unwrap();
        let problems = project.problems().await;
        assert!(
            problems.contains("screenshots/dark.png: must be a PNG"),
            "{problems}"
        );
    }
}

#[tokio::test]
async fn a_package_that_needs_node_is_named_with_the_path_to_it() {
    let project = Project::new(&[
        (
            "endpoints/x.ts",
            "import '../lib/files'; export default {};",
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
        project.problems().await,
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
        let error = project.problems().await;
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
    assert!(
        find(&project.files().await, SERVER, ".js")
            .1
            .contains("from npm")
    );
}

/// The `node` variant of a package is never chosen.
#[tokio::test]
async fn old_and_new_package_formats_work() {
    let project = Project::new(&[
        ("endpoints/x.ts", USES_A),
        (
            "node_modules/a/package.json",
            r#"{ "exports": { "node": "./node.js", "default": "./main.mjs" } }"#,
        ),
        ("node_modules/a/node.js", "module.exports = require('fs');"),
        (
            "node_modules/a/main.mjs",
            "import old from 'old'; export const a = () => old.kind;",
        ),
        ("node_modules/old/package.json", r#"{ "main": "lib.js" }"#),
        ("node_modules/old/lib.js", "exports.kind = 'commonjs';"),
    ]);
    assert!(
        find(&project.files().await, SERVER, ".js")
            .1
            .contains("commonjs")
    );
}

#[tokio::test]
async fn mistakes_name_the_file_and_line() {
    for (code, reason) in [
        ("\nexport default {", "endpoints/x.ts:2"),
        (
            "\nimport { a } from 'missing'; export default a;",
            "endpoints/x.ts:2",
        ),
        (
            "\nimport { a } from '../lib/gone'; export default a;",
            "../lib/gone",
        ),
        (
            "\nimport { nope } from '../lib/s'; export default nope;",
            "nope",
        ),
    ] {
        let project = Project::new(&[
            ("endpoints/x.ts", code),
            ("lib/s.ts", "export const s = 1;"),
        ]);
        let error = project.problems().await;
        assert!(
            error.contains(reason) && error.contains("x.ts"),
            "{code}\n{error}"
        );
        assert!(!error.contains('\0'), "{error}");
    }
}

#[tokio::test]
async fn the_config_is_required() {
    let project = Project::new(&[]);
    std::fs::remove_file(project.0.join("app.config.ts")).unwrap();
    assert_eq!(project.problems().await, "app.config.ts is missing");
}

#[tokio::test]
async fn the_source_map_leads_back_to_the_source() {
    let source = "interface Removed { a: number }\n\nexport default {\n  handler(): string {\n    return 'marker';\n  },\n};";
    let project = Project::new(&[("endpoints/x.ts", source)]);
    let files = project.files().await;
    let code = find(&files, SERVER, ".js").1;
    let (line, text) = (code.lines().enumerate())
        .find(|(_, text)| text.contains("marker"))
        .unwrap();
    let map = find(&files, SERVER_MAP, ".map").1;
    let map = oxc_sourcemap::SourceMap::from_json_string(map).unwrap();
    let table = map.generate_lookup_table();
    let column = text.find("return").unwrap();
    let token = map
        .lookup_source_view_token(&table, line as u32, column as u32)
        .unwrap();
    assert!(token.get_source().unwrap().ends_with("endpoints/x.ts"));
    assert_eq!(token.get_src_line() + 1, 5);
}
