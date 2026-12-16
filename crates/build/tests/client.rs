mod common;

use app_build::{Mode, own_client};
use common::{Project, build, find};

const PAGE: &str = "<!doctype html><html><head><title>x</title></head><body><script type=\"module\" src=\"./main.ts\"></script></body></html>";

#[tokio::test]
async fn the_page_points_to_what_was_built() {
    let project = Project::new(&[
        ("client/index.html", "<html><head><link rel=icon href='icon.svg'><link rel=stylesheet href=./base.css></head>
            <body><a href='about'>About</a><img src='./logo.png?v=1'><img src='/photo.jpg'><img src='https://example.com/a.png'>
            <script type=module src=./main.tsx></script></body></html>"),
        ("client/main.tsx", "import logo from './logo.png'; document.title = logo;"),
        ("client/base.css", "p { color: red }"),
        ("client/logo.png", "LOGO"),
        ("client/icon.svg", "<svg/>"),
        ("client/public/photo.jpg", "PHOTO"),
        ("client/public/deep/robots.txt", "ROBOTS"),
    ]);
    let files = project.files().await;
    let page = find(&files, "client/index.html", "").1;
    let url = |start, end| {
        find(&files, start, end)
            .0
            .strip_prefix("client")
            .unwrap()
            .to_string()
    };
    let logo = url("client/_app/logo-", ".png");
    for part in [
        url("client/_app/main-", ".js"),
        url("client/_app/style-", ".css"),
        url("client/_app/icon-", ".svg"),
        format!("\"{logo}?v=1\""),
        "href='about'".into(),
        "src='/photo.jpg'".into(),
        "https://example.com/a.png".into(),
    ] {
        assert!(page.contains(&part), "{part}\n{page}");
    }
    assert!(!page.contains("base.css"), "{page}");
    assert!(find(&files, "client/_app/main-", ".js").1.contains(&logo));
    assert_eq!(find(&files, "client/photo.jpg", "").1, "PHOTO");
    assert_eq!(find(&files, "client/deep/robots.txt", "").1, "ROBOTS");
    // Source maps must never be among the files that are served.
    assert!(
        files
            .keys()
            .any(|path| path.starts_with("client-maps/_app/main-"))
    );
    assert!(
        !files
            .keys()
            .any(|path| path.starts_with("client/") && path.ends_with(".map"))
    );
    let script = find(&files, "client/_app/main-", ".js").1;
    assert!(!script.contains("sourceMappingURL"), "{script}");
}

#[tokio::test]
async fn style_sheets_keep_their_order() {
    let project = Project::new(&[
        (
            "client/index.html",
            &PAGE.replace("<title>", "<link rel='stylesheet' href='./0.css'><title>"),
        ),
        (
            "client/main.ts",
            "import './1.css'; import './part'; import './5.css'; import('./later');",
        ),
        (
            "client/part.ts",
            "import './2.css'; import s from './m.module.css'; document.title = s.x;",
        ),
        ("client/later.ts", "import './6.css'; console.log('later');"),
        ("client/0.css", ".a { top: 10px }"),
        ("client/1.css", ".a { top: 11px }"),
        ("client/2.css", ".a { top: 12px }"),
        (
            "client/m.module.css",
            "@import './3.css'; @import 'pkg/4.css' layer(base); .x { top: 15px }",
        ),
        ("client/3.css", ".a { top: 13px }"),
        ("node_modules/pkg/4.css", ".a { top: 14px }"),
        ("client/5.css", ".a { top: 16px }"),
        ("client/6.css", ".a { top: 17px }"),
    ]);
    let files = project.files().await;
    let css = find(&files, "client/_app/style-", ".css").1;
    let places: Vec<_> = (10..=17).map(|n| css.find(&format!("top:{n}px"))).collect();
    assert!(
        places.iter().all(Option::is_some) && places.is_sorted(),
        "{css}"
    );
    assert!(css.contains("@layer base"), "{css}");
}

#[tokio::test]
async fn class_names_match_between_css_and_scripts() {
    let project = Project::new(&[
        ("client/index.html", PAGE),
        (
            "client/main.ts",
            "import s from './m.module.css'; document.body.className = s.big;",
        ),
        (
            "client/m.module.css",
            ".base { top: 1px } .big { composes: base; left: 2px }",
        ),
    ]);
    let files = project.files().await;
    let script = find(&files, "client/_app/main-", ".js").1;
    let css = find(&files, "client/_app/style-", ".css").1;
    for name in ["_base", "_big"] {
        let class = css
            .split(['.', '{'])
            .find(|part| part.ends_with(name))
            .unwrap();
        assert!(script.contains(class), "{class}\n{script}");
    }
}

#[tokio::test]
async fn files_named_in_css_are_included() {
    let project = Project::new(&[
        ("client/index.html", PAGE),
        ("client/main.ts", "import 'pkg/main.css'; import './a.css';"),
        (
            "client/a.css",
            "@import './sub/b.css'; .a { background: url('/public.png') }
            .c { background: url('data:image/png;base64,AA==') } .d { clip-path: url(#shape) }",
        ),
        ("client/sub/b.css", ".b { background: url(./my%20pic.png) }"),
        ("client/sub/my pic.png", "PIC"),
        (
            "node_modules/pkg/main.css",
            "@font-face { font-family: f; src: url(fonts/f.woff2?#iefix) }",
        ),
        ("node_modules/pkg/fonts/f.woff2", "FONT"),
    ]);
    let files = project.files().await;
    let css = find(&files, "client/_app/style-", ".css").1;
    let font = find(&files, "client/_app/f-", ".woff2");
    let picture = find(&files, "client/_app/my-pic-", ".png");
    assert_eq!((font.1, picture.1), ("FONT", "PIC"));
    for part in [
        font.0.replace("client", "") + "?#iefix",
        picture.0.replace("client", ""),
        "/public.png".into(),
        "data:image/png;base64,AA==".into(),
        "#shape".into(),
    ] {
        assert!(css.contains(&part), "{part}\n{css}");
    }
}

#[tokio::test]
async fn server_code_cannot_end_up_in_the_browser() {
    let endpoint = (
        "endpoints/x.ts",
        "export const key = 'SECRET'; export type X = { a: 1 }; export default { key };",
    );
    let shared = (
        "client/api.ts",
        "import { key } from '../endpoints/x'; console.log(key);",
    );
    let page = ("client/index.html", PAGE);
    let project = Project::new(&[
        endpoint,
        page,
        shared,
        ("client/main.ts", "import './api';"),
    ]);
    let error = project.problems().await;
    assert!(
        error.starts_with("endpoints/x.ts is server code"),
        "{error}"
    );
    assert!(
        error.ends_with("  client/main.ts\n  > client/api.ts\n  > endpoints/x.ts"),
        "{error}"
    );

    let types = "import type { X } from '../endpoints/x'; const x: X = { a: 1 }; console.log(x);";
    let project = Project::new(&[endpoint, page, ("client/main.ts", types)]);
    let files = project.files().await;
    for (path, bytes) in files.iter().filter(|(path, _)| path.starts_with("client")) {
        assert!(!String::from_utf8_lossy(bytes).contains("SECRET"), "{path}");
    }
}

#[tokio::test]
async fn the_page_can_call_endpoints_without_listing_them() {
    let project = Project::new(&[
        ("client/index.html", PAGE),
        (
            "client/main.ts",
            "import { call } from 'script-server/client'; call('orders.create');",
        ),
        ("endpoints/x.ts", "export default { name: 'admin.delete' };"),
    ]);
    let files = project.files().await;
    let script = find(&files, "client/_app/main-", ".js").1;
    assert!(script.contains("/_app/call/"), "{script}");
    for (path, bytes) in files.iter().filter(|(path, _)| path.starts_with("client")) {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("admin.delete"), "{path}");
    }
}

#[tokio::test]
async fn mistakes_are_explained() {
    let script = |code| [("client/index.html", PAGE), ("client/main.ts", code)];
    let css = |css| {
        [
            ("client/index.html", PAGE),
            ("client/main.ts", "import './a.css';"),
            ("client/a.css", css),
        ]
    };
    let page = |html| [("client/index.html", html)];
    let cases: Vec<(Vec<(&str, &str)>, &str)> = vec![
        (script("\nimport './gone';").into(), "client/main.ts:2"),
        (script("import './gone.css';").into(), "./gone.css"),
        (script("import './gone.png';").into(), "./gone.png"),
        (css("a { top: 1px }\n}").into(), "client/a.css:2"),
        (
            css("@import './gone.css';").into(),
            "\"./gone.css\" was not found",
        ),
        (
            css("@import 'https://example.com/a.css';").into(),
            "Link to it in client/index.html",
        ),
        (
            css("\n.a { background: url(gone.png) }").into(),
            "client/a.css:2: the file \"gone.png\" was not found",
        ),
        (
            page("<p>hello</p>").into(),
            "client/index.html: it needs one <head>",
        ),
        (
            page("<head></head><img src=gone.png>").into(),
            "client/index.html: the file \"gone.png\" was not found",
        ),
        (
            page("<head><script src=main.js></script></head>").into(),
            "needs type=\"module\"",
        ),
        (vec![("client/main.ts", "")], "client/index.html: "),
        (
            vec![
                ("client/index.html", PAGE),
                ("client/main.ts", ""),
                ("client/public/_app/x", ""),
            ],
            "the server uses /_app itself",
        ),
        (
            vec![
                ("client/index.html", PAGE),
                ("client/main.ts", ""),
                ("client/public/index.html", ""),
            ],
            "would replace",
        ),
    ];
    for (files, reason) in cases {
        let error = Project::new(&files).problems().await;
        assert!(error.contains(reason), "expected {reason}\n{error}");
        assert!(!error.contains("app-build-"), "shows a full path\n{error}");
    }
}

#[tokio::test]
async fn several_mistakes_are_shown_at_once() {
    let project = Project::new(&[
        ("client/index.html", PAGE),
        ("client/main.ts", "import './a.css'; import './b.css';"),
        ("client/a.css", "a { top: 1px }}"),
        ("client/b.css", "@import './gone.css';"),
    ]);
    let error = project.problems().await;
    for part in ["client/a.css:1", "client/b.css:1"] {
        assert!(error.contains(part), "{part}\n{error}");
    }
}

/// The same project gives the same bytes, also in another folder.
#[tokio::test]
async fn builds_are_repeatable() {
    let files = [
        ("client/index.html", PAGE),
        (
            "client/main.ts",
            "import s from './m.module.css'; import p from './p.png'; import('./a'); import('./b'); document.title = s.x + p;",
        ),
        (
            "client/a.ts",
            "import './a.css'; import { c } from './c'; console.log('a', c);",
        ),
        (
            "client/b.ts",
            "import './b.css'; import { c } from './c'; console.log('b', c);",
        ),
        ("client/c.ts", "export const c = 'shared by two';"),
        (
            "client/m.module.css",
            ".x { color: red } .y { color: blue }",
        ),
        ("client/a.css", ".a { top: 1px }"),
        ("client/b.css", ".a { top: 2px; background: url(p.png) }"),
        ("client/p.png", "PICTURE"),
        (
            "endpoints/x.ts",
            "import { c } from '../client/c'; export default { c };",
        ),
        ("endpoints/y.ts", "export default 'y';"),
    ];
    for mode in [Mode::Development, Mode::Production] {
        let first = build(&Project::new(&files).0, mode).await.unwrap();
        for _ in 0..5 {
            let next = build(&Project::new(&files).0, mode).await.unwrap();
            assert!(
                first.keys().eq(next.keys()),
                "{:?}\n{:?}",
                first.keys(),
                next.keys()
            );
            for (path, bytes) in &first {
                assert!(*bytes == next[path], "{path} differs");
                assert!(
                    !String::from_utf8_lossy(bytes).contains("app-build-"),
                    "{path}"
                );
            }
        }
    }
}

/// Other JSX libraries are chosen in tsconfig.json, as in other tools.
#[tokio::test]
async fn tsconfig_chooses_the_jsx_library() {
    let project = Project::new(&[
        (
            "tsconfig.json",
            r#"{ "compilerOptions": { "jsx": "react-jsx", "jsxImportSource": "tiny" } }"#,
        ),
        ("client/index.html", &PAGE.replace("main.ts", "main.tsx")),
        ("client/main.tsx", "document.title = <p>hi</p>;"),
        (
            "node_modules/tiny/package.json",
            r#"{ "exports": { "./jsx-runtime": "./jsx.js" } }"#,
        ),
        (
            "node_modules/tiny/jsx.js",
            "export const jsx = () => 'TINY';",
        ),
    ]);
    let files = project.files().await;
    assert!(find(&files, "client/_app/main-", ".js").1.contains("TINY"));
}

#[tokio::test]
async fn an_app_may_have_no_front_end() {
    let files = Project::new(&[("endpoints/x.ts", "export default 1;")])
        .files()
        .await;
    assert!(files.keys().all(|path| path.starts_with("server/")));
}

#[test]
fn a_front_end_can_have_its_own_build() {
    let project = Project::new(&[("src/page.html", "<p>hi"), ("old/index.html", "old")]);
    let make = "mkdir -p out/assets && cp src/page.html out/index.html \
        && echo 1 > out/assets/a.js && echo 2 > out/assets/a.js.map && echo 3 > out/.env";
    let files = own_client(&project.0, make, "out").unwrap();
    let names: Vec<_> = files.keys().map(String::as_str).collect();
    let expected = [
        "client-maps/assets/a.js.map",
        "client/assets/a.js",
        "client/index.html",
    ];
    assert_eq!(names, expected);

    let problem = |command: &str, output: &str| {
        own_client(&project.0, command, output)
            .expect_err("should not build")
            .to_string()
    };
    assert!(problem("exit 3", "old").contains("\"exit 3\" failed"));
    assert!(problem("true", "missing").contains("did not create missing"));
    assert!(problem("true", "src").contains("src has no index.html"));
    // Publishing these would publish the server's code, or someone's home.
    for output in [".", "..", "old/..", "/", "../"] {
        let problem = problem("true", output);
        assert!(problem.contains("must be a folder inside"), "{problem}");
    }
    std::os::unix::fs::symlink("/etc", project.0.join("link")).unwrap();
    assert!(problem("true", "link").contains("must be a folder inside"));
    std::os::unix::fs::symlink("/etc/passwd", project.0.join("old/users")).unwrap();
    assert!(problem("true", "old").contains("old/users is a link"));
    assert!(problem("mkdir -p app/auth", "app").contains("the server uses /auth"));
}
