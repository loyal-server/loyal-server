//! `new`, `check` and `test`. Type checking downloads TypeScript the first time.

use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

fn run(command: &str, project: &Path) -> (bool, String) {
    let output: Output = Command::new(env!("CARGO_BIN_EXE_script-server"))
        .arg(command)
        .arg(project)
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(text).unwrap())
}

/// A folder for the project `shop`, made from the template.
fn shop() -> TempDir {
    let folder = TempDir::new().unwrap();
    let (is_ok, text) = run("new", &folder.path().join("shop"));
    assert!(is_ok, "{text}");
    folder
}

fn save(project: &Path, name: &str, text: &str) {
    let path = project.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_new_project_works_at_once() {
    let folder = shop();
    let project = folder.path().join("shop");
    for (command, expected) in [
        ("check", "no problems"),
        ("test", "2 passed"),
        ("build", "shop-0.1.0-"),
    ] {
        let (is_ok, text) = run(command, &project);
        assert!(is_ok && text.contains(expected), "{command}: {text}");
    }
    let config = std::fs::read_to_string(project.join("app.config.ts")).unwrap();
    assert!(config.contains("\"shop\""), "{config}");

    // Nothing is overwritten, and a name that would fail later fails now.
    let (is_ok, text) = run("new", &project);
    assert!(!is_ok && text.contains("already has files"), "{text}");
    for name in ["a b", "-a", "é"] {
        let path = folder.path().join("x").join(name);
        let (is_ok, text) = run("new", &path);
        assert!(!is_ok && !path.exists(), "{name}: {text}");
    }
}

#[test]
fn the_example_is_in_order() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/orders");
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");
    let output = Command::new(env!("CARGO_BIN_EXE_script-server"))
        .args(["check", "--json"])
        .arg(&project)
        .output()
        .unwrap();
    let app: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(app["scopes"]["orders:read"]["access"], "read");
    let create = &app["endpoints"][0];
    assert_eq!(create["access"], "public");
    assert_eq!(create["errors"]["unknown_sku"]["status"], 404);
    assert_eq!(create["input"]["properties"]["quantity"]["maximum"], 100);
    assert_eq!(
        app["endpoints"][1]["mcp"],
        serde_json::json!({ "scope": "orders:read", "readOnly": true })
    );
    let (is_ok, text) = run("test", &project);
    assert!(is_ok && text.contains("5 passed"), "{text}");
}

#[test]
fn check_finds_every_kind_of_mistake() {
    let folder = shop();
    let project = folder.path().join("shop");
    // Endpoints have nothing of a browser, and front ends have all of it.
    save(
        &project,
        "endpoints/greet.ts",
        "import { defineEndpoint } from 'script-server';
export default defineEndpoint({
  name: 'greet', path: '/greet', access: 'private',
  handler: () => document.title,
});",
    );
    save(&project, "client/main.ts", "document.title = 5;");
    save(&project, "lib/shared.ts", "export const a: string = 1;");
    save(&project, "client/other.ts", "import '../lib/shared';");
    let (is_ok, text) = run("check", &project);
    assert!(!is_ok);
    for expected in [
        "endpoints/greet.ts: \"access\" must be",
        "endpoints/greet.ts:3:34: ",
        "endpoints/greet.ts:4:18: Cannot find name 'document'",
        "client/main.ts:1:1: ",
        "lib/shared.ts:1:14: ",
    ] {
        assert_eq!(text.matches(expected).count(), 1, "{expected}: {text}");
    }
    let (is_ok, _) = run("build", &project);
    assert!(!is_ok && !project.join("dist").exists());
}

#[test]
fn schemas_give_handlers_their_types() {
    let folder = shop();
    let project = folder.path().join("shop");
    let endpoint = |input: &str, output: &str, handler: &str| {
        let text = format!(
            "import {{ defineEndpoint, schema }} from 'script-server';
const exact = <T>() => <U>(_: (<V>() => V extends T ? 1 : 2) extends (<V>() => V extends U ? 1 : 2) ? U : never) => {{}};
export default defineEndpoint({{ name: 'greet', path: '/greet', access: 'public',
  {input}
  {output}
  {handler}
}});"
        );
        save(&project, "endpoints/greet.ts", &text);
        run("check", &project)
    };
    let input = "input: schema.object({
    a: schema.string().min(1).pattern(/^a/), b: schema.int().optional(), c: schema.oneOf('x', 'y').default('x'),
    d: schema.array(schema.object({ e: schema.number().nullable() })).max(3), f: schema.record(schema.boolean()) }),";
    let output = "output: schema.object({ n: schema.number(), o: schema.string().default('') }),";
    let got = "{ a: string; b?: number; c: 'x' | 'y'; d: { e: number | null }[]; f: Record<string, boolean> }";
    let good =
        format!("handler: ({{ input }}) => {{ exact<{got}>()(input); return {{ n: 1 }}; }},");
    let (is_ok, text) = endpoint(input, output, &good);
    assert!(is_ok, "{text}");
    let (is_ok, text) = endpoint(
        "",
        "",
        "handler: async ({ input }) => { exact<null>()(input); },",
    );
    assert!(is_ok, "{text}");

    let errors = "errors: { gone: { status: 410, message: 'Gone' } },";
    let throws = |code: &str| format!("handler: ({{ error }}) => {{ throw error('{code}'); }},");
    let (is_ok, text) = endpoint(errors, "", &throws("gone"));
    assert!(is_ok, "{text}");

    for (input, output, handler) in [
        (errors, "", throws("other").as_str()),
        ("", "", throws("gone").as_str()),
        ("mcp: { expose: true },", "", "handler() {},"),
        (input, output, "handler: ({ input }) => ({ n: input.b }),"),
        (input, output, "handler: ({ input }) => ({ n: input.z }),"),
        (input, output, "handler: () => ({ n: 'text' }),"),
        (input, output, "handler: () => {},"),
        ("", "", "handler: () => 1,"),
        ("input: schema.boolean().min(1),", "", "handler() {},"),
        ("input: schema.string().optional(),", "", "handler() {},"),
        (
            "input: schema.array(schema.string().default('')),",
            "",
            "handler() {},",
        ),
    ] {
        let (is_ok, text) = endpoint(input, output, handler);
        assert!(
            !is_ok && text.contains("endpoints/greet.ts:"),
            "{input} {handler} {text}"
        );
    }
    // Mistakes that only show when the app is loaded name the field.
    for (input, problem) in [
        (
            "input: schema.string().pattern('(?=a)'),",
            "endpoints/greet.ts: input: the pattern (?=a) uses",
        ),
        (
            "input: schema.object({ a: schema.string().max(-1) }),",
            "endpoints/greet.ts: input.a: \"maxLength\" must be",
        ),
        (
            "input: schema.string().optional() as any,",
            "at endpoints/greet.ts:3:16",
        ),
    ] {
        let (is_ok, text) = endpoint(input, "", "handler() {},");
        assert!(!is_ok && text.contains(problem), "{problem}: {text}");
    }
}

#[test]
fn tests_use_the_real_app() {
    let folder = shop();
    let project = folder.path().join("shop");
    save(
        &project,
        "endpoints/a.ts",
        "import { schema } from 'script-server';
const text = schema.string(); let calls = 0;
export default { name: 'a', method: 'PUT', path: '/a', access: 'public', input: text, output: schema.array(text),
  handler: async ({ input, request, sleep }) => {
    if (input === 'loop') while (true);
    if (input === 'throw') throw new Error('why');
    return [`${++calls}`, typeof request, input];
  } };",
    );
    save(
        &project,
        "tests/pass.test.ts",
        "import { expect, test } from 'script-server/test';
test('every call starts fresh', async ({ app }) => {
  const results = await Promise.all(['x', 'y', 'z'].map((n) => app.call('a', n)));
  // Endpoints cannot ask the server for anything, unlike tests.
  expect(results.map(({ output }) => output)).toEqual(['x', 'y', 'z'].map((n) => ['1', 'undefined', n]));
});
test('limits are real', async ({ app }) => {
  expect((await app.call('a', 'loop')).error).toMatchObject({ code: 'time_limit', status: 504 });
});
test('errors have a reason', async ({ app }) => {
  const { output, error } = await app.call('a', 'throw');
  expect(output).toBe(undefined);
  expect(error?.message).toBe('Internal error');
  expect(error?.detail).toContain('endpoints/a.ts:6:34');
});
test('matchers', async () => {
  expect({ a: [1, { b: 2 }], c: undefined }).toEqual({ a: [1, { b: 2 }] });
  expect({ a: 1 }).not.toEqual({ a: 1, b: null });
  expect([1, 2]).not.toEqual([1]);
  expect([1]).not.toEqual({ 0: 1 });
  expect(new Map([[1, { a: 1 }]])).toEqual(new Map([[1, { a: 1 }]]));
  expect(new Date(1)).not.toEqual(new Date(2));
  expect({ a: 1, b: { c: 2, d: 3 } }).toMatchObject({ b: { c: 2 } });
  expect({ a: 1 }).not.toBe({ a: 1 });
  expect(NaN).toBe(NaN);
  expect('abc').toContain('b');
  expect([1, 2]).not.toContain(3);
  const circle: any = {}; circle.self = circle;
  const other: any = {}; other.self = other;
  expect(circle).toEqual(other);
  await expect(async () => { throw new TypeError('bad x'); }).toThrow('bad');
  await expect(() => 1).not.toThrow();
});",
    );
    let (is_ok, text) = run("test", &project);
    assert!(is_ok && text.contains("6 passed"), "{text}");
    let (is_ok, text) = run("check", &project);
    // `a.ts` is written without types on purpose.
    assert!(!is_ok && !text.contains("tests/"), "{text}");

    save(
        &project,
        "tests/fail.test.ts",
        "import { expect, test } from 'script-server/test';
test('wrong', () => {
  expect(1).toBe(2);
});
test('unknown', async ({ app }) => {
  await app.call('b');
});
test('not awaited', () => {
  void expect(() => 1).toThrow();
});",
    );
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok);
    for expected in [
        "6 passed, 3 failed",
        "expected 1 to be 2\n        at tests/fail.test.ts:3:13",
        "there is no endpoint \"b\"",
        "to throw \"\", but it did not throw",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    assert!(!text.contains("app:///"), "{text}");
}

#[test]
fn a_project_without_tests_says_so() {
    let folder = shop();
    let project = folder.path().join("shop");
    std::fs::remove_dir_all(project.join("tests")).unwrap();
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok && text.contains("there are no tests"), "{text}");
}
