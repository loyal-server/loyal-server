//! `new`, `check` and `test`. Type checking downloads TypeScript the first time.

use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

fn run(command: &str, project: &Path) -> (bool, String) {
    let output: Output = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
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
    let docker = std::fs::read_to_string(project.join("Dockerfile")).unwrap();
    assert!(docker.contains("-v shop-data:/data") && !docker.contains("my-app"));
    let ignored = std::fs::read_to_string(project.join(".dockerignore")).unwrap();
    assert!(ignored.ends_with("*\n!dist/\n"), "{ignored}");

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
    // As `new` would make them.
    let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("files/template");
    for (made, from) in [
        ("Dockerfile", "Dockerfile"),
        (".dockerignore", "dockerignore"),
    ] {
        let expected = std::fs::read_to_string(template.join(from)).unwrap();
        let found = std::fs::read_to_string(project.join(made)).unwrap();
        assert_eq!(found, expected.replace("my-app", "orders"), "{made}");
    }
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");
    let output = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
        .args(["check", "--json"])
        .arg(&project)
        .output()
        .unwrap();
    let app: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(app["scopes"]["orders:read"]["access"], "read");
    let create = &app["endpoints"][1];
    assert_eq!(create["access"], "user");
    assert_eq!(create["errors"]["unknown_sku"]["status"], 404);
    assert_eq!(create["input"]["properties"]["quantity"]["maximum"], 100);
    assert_eq!(
        app["endpoints"][3]["limits"],
        serde_json::json!({ "seconds": 0.5, "memoryMB": 64, "bodyKB": 1024, "atOnce": 2, "perMinute": 300 })
    );
    assert_eq!(app["endpoints"][4]["reuse"], true);
    assert_eq!(
        app["endpoints"][4]["mcp"],
        serde_json::json!({ "readOnly": true })
    );
    assert_eq!(app["endpoints"][4]["scope"], "orders:read");
    let (is_ok, text) = run("test", &project);
    assert!(is_ok && text.contains("13 passed"), "{text}");
}

#[test]
fn check_finds_every_kind_of_mistake() {
    let folder = shop();
    let project = folder.path().join("shop");
    // Endpoints have nothing of a browser, and front ends have all of it.
    save(
        &project,
        "endpoints/greet.ts",
        "import { defineEndpoint } from 'loyal-server';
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
    // These call the endpoint that this replaces.
    std::fs::remove_dir_all(project.join("tests")).unwrap();
    std::fs::remove_dir_all(project.join("client")).unwrap();
    let endpoint = |input: &str, output: &str, handler: &str| {
        let text = format!(
            "import {{ defineEndpoint, schema }} from 'loyal-server';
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
        ("mcp: { expose: true, scope: 'a:b' },", "", "handler() {},"),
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
fn callers_get_the_types_of_each_endpoint() {
    let folder = shop();
    let project = folder.path().join("shop");
    let find = "import { defineEndpoint, schema } from 'loyal-server';
export default defineEndpoint({ name: 'find', method: 'GET', path: '/find', access: 'public',
  input: schema.object({ id: schema.int(), size: schema.oneOf('s', 'm').default('m') }),
  output: schema.object({ size: schema.string() }), handler: ({ input }) => input });";
    // Returning more than the schema has is fine for types, but not at runtime.
    save(&project, "endpoints/deep/find.it.ts", find);
    // Neither of these may hide mistakes in the others.
    save(
        &project,
        "endpoints/plain.ts",
        "export default { name: 'plain', path: '/plain', access: 'public', handler() {} };",
    );
    save(
        &project,
        "endpoints/any.ts",
        "export default { name: 'any', path: '/any', access: 'public', handler() {} } as any;",
    );
    let good = "
const a: string = (await app.call('find', { id: 1 })).size;
const b: string = (await app.call('find', { id: 1, size: 's' }, { signal })).size;
const c: string = (await app.call('greet')).text;
const d: string = (await app.call('greet', {})).text;
";
    let client = |code: &str| {
        let code = code.replace("app.call", "call");
        let code = format!(
            "import {{ call }} from 'loyal-server/client';\nconst {{ signal }} = new AbortController();{code}"
        );
        save(&project, "client/main.ts", &code);
        run("check", &project)
    };
    let (is_ok, text) = client(good);
    assert!(is_ok, "{text}");
    let bad = "
await app.call('find');
await app.call('find', { id: '1' });
await app.call('find', { id: 1, size: 'l' });
await app.call('find', { id: 1, other: 1 });
(await app.call('find', { id: 1 })).other;
await app.call('other');
await app.call('plain');
await app.call('any');
";
    let (is_ok, text) = client(bad);
    assert!(!is_ok);
    for line in 3..11 {
        assert!(
            text.contains(&format!("client/main.ts:{line}:")),
            "{line}: {text}"
        );
    }
    // Tests have the same types, but get errors as a value.
    client("");
    save(
        &project,
        "tests/types.test.ts",
        "import { test } from 'loyal-server/test';
test('a', async ({ app }) => {
  const { output, error } = await app.call('find', { id: 1 });
  if (error) error.code.length; else output.size.length;
  await app.call('find', { id: '1' });
  output.size;
});",
    );
    let (is_ok, text) = run("check", &project);
    assert!(!is_ok);
    for line in 1..7 {
        let expected = line > 4;
        let found = text.contains(&format!("tests/types.test.ts:{line}:"));
        assert_eq!(found, expected, "{line}: {text}");
    }

    // Front ends with a build of their own use a file, with the same types.
    std::fs::remove_file(project.join("tests/types.test.ts")).unwrap();
    save(
        &project,
        "client/main.ts",
        "import { call } from '../.loyal-server/call.js';
const { text } = await call('greet');
await call('other');
document.title = text;",
    );
    let (is_ok, text) = run("check", &project);
    assert!(!is_ok && text.contains("client/main.ts:3:12: "), "{text}");
    assert_eq!(text.matches("client/main.ts").count(), 1, "{text}");
}

#[test]
fn tests_use_the_real_app() {
    let folder = shop();
    let project = folder.path().join("shop");
    save(
        &project,
        "endpoints/a.ts",
        "import { defineEndpoint, schema } from 'loyal-server';
const text = schema.string(); let calls = 0;
export default defineEndpoint({ name: 'a', method: 'PUT', path: '/a', access: 'public', input: text, output: schema.array(text),
  handler: async ({ input, ...rest }) => {
    if (input === 'loop') while (true);
    if (input === 'throw') throw new Error('why');
    return [`${++calls}`, typeof (rest as any).request, input];
  } });",
    );
    save(
        &project,
        "tests/pass.test.ts",
        "import { expect, test } from 'loyal-server/test';
test('every call starts fresh', async ({ app }) => {
  const results = await Promise.all(['x', 'y', 'z'].map((n) => app.call('a', n)));
  // What tests use to reach the app is not there for endpoints.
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
    assert!(is_ok, "{text}");

    save(
        &project,
        "tests/fail.test.ts",
        "import { expect, test } from 'loyal-server/test';
test('wrong', () => {
  expect(1).toBe(2);
});
test('unknown', async ({ app }) => {
  await (app.call as any)('b');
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
fn tests_answer_what_the_app_fetches() {
    let folder = shop();
    let project = folder.path().join("shop");
    save(
        &project,
        "app.config.ts",
        "import { defineApp } from 'loyal-server';
export default defineApp({ name: 'shop', version: '1', fetch: { allow: ['pay.example'] },
  scopes: { 'pay:read': { access: 'read', description: 'See payments' } } });",
    );
    save(
        &project,
        "endpoints/pay.ts",
        "import { defineEndpoint, schema } from 'loyal-server';
const text = schema.string();
export default defineEndpoint({ name: 'pay', path: '/pay', access: 'public', input: schema.object({ n: text }), output: text,
  description: 'Pays', scope: 'pay:read', mcp: { expose: true, readOnly: true },
  handler: async ({ input: { n }, fetch }) => {
    const body = n === 'bytes' ? new Uint8Array([255, 0]) : JSON.stringify({ n });
    const answer = await fetch(`https://${n === 'evil' ? 'evil' : 'pay'}.example/${n}`, { method: 'POST', body });
    const { id } = await answer.json();
    return `${answer.status} ${answer.headers['content-type']} ${id}`;
  } });",
    );
    save(
        &project,
        "tests/pay.test.ts",
        "import { expect, test } from 'loyal-server/test';
test('answers', async ({ app }) => {
  const seen: string[] = [];
  app.onFetch(async (request) => {
    seen.push(`${request.method} ${request.url} ${request.body}`);
    if (request.url.endsWith('/none')) return undefined;
    if (request.url.endsWith('/moved')) return { status: 307, headers: { location: 'https://evil.example/' } };
    if (request.url.endsWith('/text')) return { body: new Uint8Array([123, 125]) };
    return { status: 201, json: { id: request.headers['user-agent'] } };
  });
  const all = await Promise.all(['a', 'bytes', 'text', 'none', 'moved', 'evil'].map((n) => app.call('pay', { n })));
  expect(all.slice(0, 3).map(({ output }) => output)).toEqual(
    ['201 application/json shop/1', '201 application/json shop/1', '200 undefined undefined']);
  expect(all[3]!.error?.detail).toContain('pay.example: the test has no answer for POST https://pay.example/none');
  expect(all[4]!.error?.detail).toContain('evil.example is not in \"fetch.allow\"');
  expect(all[5]!.error?.detail).toContain('evil.example is not in \"fetch.allow\"');
  expect(seen.sort()[0]).toBe('POST https://pay.example/a {\"n\":\"a\"}');
  expect(seen[1]).toBe('POST https://pay.example/bytes /wA=');
  expect(seen.length).toBe(5);
});
test('the next test starts without an answer', async ({ app }) => {
  expect((await app.call('pay', { n: 'a' })).error?.detail).toContain('Answer with app.onFetch');
});",
    );
    let (is_ok, text) = run("test", &project);
    assert!(is_ok && text.contains("4 passed"), "{text}");
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");
    let warning = "endpoints/pay.ts: is \"readOnly\" but uses fetch";
    assert!(text.contains(warning), "{text}");

    save(
        &project,
        "tests/pay.test.ts",
        "import { expect, test } from 'loyal-server/test';
test('wrong in the answer', async ({ app }) => {
  app.onFetch(() => { expect(1).toBe(2); return {}; });
  await app.call('pay', { n: 'a' });
});
test('wrong status', async ({ app }) => {
  app.onFetch(() => ({ status: 'ok' as any }));
  await app.call('pay', { n: 'a' });
});
test('wrong field', async ({ app }) => {
  app.onFetch(() => ({ text: 'ok' }) as any);
  await app.call('pay', { n: 'a' });
});",
    );
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok);
    for expected in [
        "2 passed, 3 failed",
        "expected 1 to be 2\n        at tests/pay.test.ts:3:",
        "the answer to https://pay.example/a is not valid: ",
        "an answer has no \"text\"",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn front_ends_see_only_public_values() {
    let folder = shop();
    let project = folder.path().join("shop");
    let client = |env: &str, code: &str| {
        let config = format!(
            "import {{ defineApp }} from 'loyal-server';
export default defineApp({{ name: 'shop', version: '1'{env} }});"
        );
        save(&project, "app.config.ts", &config);
        let code = format!("import {{ env }} from 'loyal-server/client';\n{code}");
        save(&project, "client/main.ts", &code);
        run("check", &project)
    };
    let some = ", env: { KEY: { secret: true }, PLACE: { public: true }, MODE: {} }";
    let (is_ok, text) = client(some, "const a: string = env.PLACE; console.log(a);");
    assert!(is_ok, "{text}");
    for (env, code) in [
        (some, "env.KEY;"),
        (some, "env.MODE;"),
        (some, "env.OTHER;"),
        (some, "env.PLACE = '';"),
        (", env: {}", "env.PLACE;"),
        ("", "env.PLACE;"),
    ] {
        let (is_ok, text) = client(env, code);
        let is_found = text.contains("client/main.ts:2:");
        assert!(!is_ok && is_found, "{env} {code}: {text}");
    }
    // Handlers have all of them, and mistakes in the config are found too.
    let wrong = ", env: { KEY: { secret: true, public: true } }";
    let (is_ok, text) = client(wrong, "");
    assert!(!is_ok && text.contains("app.config.ts"), "{text}");
}

#[test]
fn environment_values_come_from_a_file() {
    let folder = shop();
    let project = folder.path().join("shop");
    let config = "import { defineApp } from 'loyal-server';
export default defineApp({ name: 'shop', version: '1', env: { PAY_KEY: { secret: true }, PLACE: { public: true } } });";
    save(&project, "app.config.ts", config);
    let endpoint = "import { defineEndpoint, schema } from 'loyal-server';
export default defineEndpoint({ name: 'sign', path: '/sign', access: 'public', input: schema.string(), output: schema.string(),
  handler: ({ input, env, crypto }) => {
    const signed: string = crypto.hmacSha256(env.PAY_KEY, input).toHex();
    if (input === 'fail') throw new Error(env.PAY_KEY);
    return env.PLACE + signed.slice(0, 8);
  } });";
    save(&project, "endpoints/sign.ts", endpoint);
    save(
        &project,
        "tests/sign.test.ts",
        "import { expect, test } from 'loyal-server/test';
test('signs', async ({ app }) => {
  expect((await app.call('sign', 'a')).output).toBe('here819f0e4c');
  expect((await app.call('sign', 'fail')).error?.detail).toContain('[PAY_KEY]');
});",
    );
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok && text.contains("not set: PAY_KEY, PLACE"), "{text}");
    save(&project, ".env", "PAY_KEY='a long key'\nPLACE=here\n");
    let (is_ok, text) = run("test", &project);
    assert!(is_ok && text.contains("3 passed"), "{text}");
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");

    save(
        &project,
        "endpoints/sign.ts",
        &endpoint.replace("env.PLACE", "env.PLAICE"),
    );
    let (is_ok, text) = run("check", &project);
    assert!(!is_ok && text.contains("endpoints/sign.ts:6:"), "{text}");
    // In an endpoint, in the front end and in a file that is only copied.
    for (file, code) in [
        (
            "endpoints/sign.ts",
            endpoint.replace("env.PAY_KEY, input", "'a long key', input"),
        ),
        ("client/main.tsx", "console.log('a long key');".into()),
        ("client/public/a.txt", "KEY=a long key".into()),
    ] {
        save(&project, "endpoints/sign.ts", endpoint);
        save(&project, "client/main.tsx", "");
        save(&project, file, &code);
        for command in ["check", "build"] {
            let (is_ok, text) = run(command, &project);
            assert!(!is_ok, "{file}: {text}");
            assert!(text.contains("the value of the secret PAY_KEY is in"));
            assert!(!text.contains("a long key"), "{text}");
        }
        assert!(!project.join("dist").exists());
    }
    save(&project, ".env", "nonsense");
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok && text.contains(".env:1: use NAME=value"), "{text}");
}

#[test]
fn check_names_what_browsers_refuse() {
    let folder = shop();
    let project = folder.path().join("shop");
    save(
        &project,
        "client/index.html",
        "<!doctype html><html><head><script>a()</script><script src=\"https://cdn.example/a.js\"></script></head><body></body></html>",
    );
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");
    assert!(
        text.contains("index.html: browsers will not run <script> without src"),
        "{text}"
    );
    assert!(text.contains("add it to browser.scripts"), "{text}");
    save(
        &project,
        "app.config.ts",
        "import { defineApp } from 'loyal-server';
export default defineApp({ name: 'shop', version: '1', browser: { scripts: ['https://cdn.example'], features: ['camera'] } });",
    );
    let (is_ok, text) = run("check", &project);
    assert!(is_ok && !text.contains("browser.scripts"), "{text}");
}

#[test]
fn each_test_file_has_its_own_database() {
    let folder = shop();
    let project = folder.path().join("shop");
    std::fs::remove_file(project.join("tests/greet.test.ts")).unwrap();
    std::fs::remove_dir_all(project.join("client")).unwrap();
    let sql = "CREATE TABLE a (n INTEGER UNIQUE) STRICT; CREATE TABLE hidden (n INTEGER) STRICT;";
    save(&project, "migrations/20260101000000_a.sql", sql);
    save(
        &project,
        "endpoints/greet.ts",
        "import { defineEndpoint, schema, sql } from 'loyal-server';
export default defineEndpoint({ name: 'add', path: '/add', access: 'public', db: { write: ['a'] }, input: schema.int(), output: schema.int(),
  handler: async ({ db, input }) => {
    if (input < 0) await db.run(sql`DELETE FROM hidden`);
    await db.run(sql`INSERT INTO a VALUES (${input})`);
    return (await db.first<{ c: number }>(sql`SELECT count(*) AS c FROM a`))!.c;
  } });",
    );
    let seed = "import { defineSeed, sql } from 'loyal-server';
export default defineSeed(async ({ db, log, crypto }) => {
  log('SEEDED', crypto.randomBytes(2).length);
  await db.transaction(async (tx) => {
    for (let n = 1; n <= 10; n++) await tx.run(sql`INSERT INTO a VALUES (${n})`);
  });
  await db.run(sql`INSERT INTO hidden VALUES (7)`);
});";
    save(&project, "seed.ts", seed);
    let file = "import { sql } from 'loyal-server';
import { expect, test } from 'loyal-server/test';
test('the app and the test share a database', async ({ app, db }) => {
  expect((await app.call('add', 11)).output).toBe(11);
  await db.run(sql`INSERT INTO a VALUES (12)`);
  expect((await app.call('add', 13)).output).toBe(13);
  expect((await db.first(sql`SELECT n FROM hidden`))).toEqual({ n: 7 });
});
test('tests in a file see what others did', async ({ app, db }) => {
  expect((await app.call('add', 14)).output).toBe(14);
  expect((await app.call('add', -1)).error?.detail).toContain('cannot write to \"hidden\"');
  await expect(() => db.run(sql`INSERT INTO a VALUES (14)`)).toThrow('UNIQUE');
  await expect(() => db.run(sql`DROP TABLE a`)).toThrow('can only read and write rows');
  await expect(() => db.all(sql`SELECT * FROM _migrations`)).toThrow('cannot read');
  await db.transaction(async (tx) => { await tx.run(sql`DELETE FROM a`); });
  expect((await app.call('add', 1)).output).toBe(1);
});";
    save(&project, "tests/a.test.ts", file);
    save(&project, "tests/b.test.ts", file);
    let (is_ok, text) = run("test", &project);
    assert!(is_ok && text.contains("4 passed"), "{text}");
    assert_eq!(text.matches("SEEDED 2").count(), 1, "{text}");
    assert!(!text.contains("migration"), "{text}");
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");

    save(
        &project,
        "seed.ts",
        &seed.replace("INTO hidden", "INTO gone"),
    );
    let (is_ok, text) = run("test", &project);
    let expected = "seed.ts failed: DatabaseError: no such table: gone";
    assert!(!is_ok && text.contains(expected), "{text}");
    assert!(text.contains("seed.ts:7:"), "{text}");
    save(
        &project,
        "seed.ts",
        "export default async ({ db }) => { db.nope; };",
    );
    let (is_ok, text) = run("check", &project);
    assert!(!is_ok && text.contains("seed.ts:1:"), "{text}");
    std::fs::remove_dir_all(project.join("migrations")).unwrap();
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok && text.contains("there are no migrations"), "{text}");
}

#[test]
fn a_project_without_tests_says_so() {
    let folder = shop();
    let project = folder.path().join("shop");
    std::fs::remove_dir_all(project.join("tests")).unwrap();
    let (is_ok, text) = run("test", &project);
    assert!(!is_ok && text.contains("there are no tests"), "{text}");
}

#[test]
fn migrations_are_tried_on_an_empty_database() {
    let folder = shop();
    let project = folder.path().join("shop");
    let add = |title: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_loyal-server"))
            .args(["migration", title])
            .arg(&project)
            .output()
            .unwrap();
        let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        (output.status.success(), text.trim_end().to_string())
    };
    let (is_ok, text) = add("Add orders");
    assert!(!is_ok && text.contains("lowercase"), "{text}");
    let (is_ok, first) = add("add_orders");
    assert!(is_ok && first.ends_with("_add_orders.sql"), "{first}");
    let write = |file: &str, sql: &str| {
        let text = std::fs::read_to_string(file).unwrap();
        std::fs::write(file, text + sql).unwrap();
    };
    let (is_ok, text) = run("check", &project);
    assert!(
        !is_ok && text.contains("there is no SQL in it yet"),
        "{text}"
    );
    write(&first, "CREATE TABLE orders (id INTEGER PRIMARY KEY);");
    // At once, and still after the first.
    let (is_ok, second) = add("add_orders");
    assert!(is_ok && second > first, "{second}");
    write(&second, "ALTER TABLE order ADD COLUMN sku TEXT;");
    save(&project, "endpoints/greet.ts", "export default 1;");
    let (is_ok, text) = run("check", &project);
    assert!(
        !is_ok && text.contains("_add_orders.sql:5:13: near \"order\""),
        "{text}"
    );
    assert!(
        text.contains("endpoints/greet.ts"),
        "all mistakes at once: {text}"
    );

    std::fs::remove_file(project.join("endpoints/greet.ts")).unwrap();
    std::fs::remove_file(project.join("tests/greet.test.ts")).unwrap();
    save(&project, "client/main.ts", "");
    std::fs::remove_file(&second).unwrap();
    let (is_ok, text) = run("check", &project);
    assert!(
        is_ok && text.contains("the table \"orders\" takes any type"),
        "{text}"
    );
}

#[test]
fn queries_and_rows_have_types() {
    let folder = shop();
    let project = folder.path().join("shop");
    std::fs::remove_dir_all(project.join("tests")).unwrap();
    std::fs::remove_dir_all(project.join("client")).unwrap();
    let sql = "CREATE TABLE a (id INTEGER PRIMARY KEY, data BLOB) STRICT;";
    save(&project, "migrations/20260101000000_a.sql", sql);
    let check = |db: &str, body: &str| {
        let text = format!(
            "import {{ defineEndpoint, sql, type DatabaseError }} from 'loyal-server';
export default defineEndpoint({{ name: 'greet', path: '/greet', access: 'public', {db}
  async handler({{ db }}) {{ {body} }} }});"
        );
        save(&project, "endpoints/greet.ts", &text);
        run("check", &project)
    };
    let db = "db: { read: ['a'] },";
    let good = "
      const rows: { id: number }[] = await db.all<{ id: number }>(sql`SELECT id FROM a WHERE id > ${1} AND data = ${new Uint8Array(1)}`);
      const row: { id: number } | null = await db.first<{ id: number }>(sql`SELECT ${sql.name('id')} FROM a`);
      const count: number = await db.run(sql.text('SELECT ?', [true]));
      const [a, b] = await db.batch<[{ x: 1 }, { y: 2 }]>([sql`SELECT 1 AS x`, sql`SELECT 2 AS y`]);
      const both: [1 | undefined, 2 | undefined] = [a[0]?.x, b[0]?.y];
      const n: number = await db.transaction(async (tx) => {
        const row = await tx.first<{ n: number }>(sql`SELECT 1 AS n`);
        await tx.batch([sql`SELECT 1`]);
        return row!.n;
      });
      const loose = (await db.all(sql`SELECT * FROM a`))[0]!.data;
      if (loose instanceof Uint8Array) loose.toHex();
      const code = ({} as DatabaseError).code === 'unique';";
    let (is_ok, text) = check(db, good);
    assert!(is_ok, "{text}");
    for (db, body, expected) in [
        (db, "await db.all('SELECT 1');", "endpoints/greet.ts:"),
        (
            db,
            "await db.all({ text: '', values: [] });",
            "endpoints/greet.ts:",
        ),
        (
            db,
            "await db.all(sql`SELECT ${undefined}`);",
            "endpoints/greet.ts:",
        ),
        (
            db,
            "await db.all(sql`SELECT ${new Date()}`);",
            "endpoints/greet.ts:",
        ),
        (
            db,
            "await db.all(sql`SELECT ${[1]}`);",
            "endpoints/greet.ts:",
        ),
        (
            db,
            "(await db.first<{ id: number }>(sql`SELECT 1`)).id;",
            "endpoints/greet.ts:",
        ),
        ("db: { reads: ['a'] },", "", "\"db\" must be like"),
        (
            "db: { read: ['b'] },",
            "",
            "greet.ts: db.read: no migration makes a table called \"b\"",
        ),
        (
            "method: 'GET', db: { write: ['a'] },",
            "",
            "a GET endpoint cannot change anything",
        ),
    ] {
        let (is_ok, text) = check(db, body);
        assert!(!is_ok && text.contains(expected), "{db} {body}: {text}");
    }
}

#[test]
fn settings_and_features_have_types_and_can_be_set() {
    let folder = shop();
    let project = folder.path().join("shop");
    let config = "import { defineApp, schema } from 'loyal-server';
export default defineApp({ name: 'shop', version: '1',
  settings: { most: schema.int().default(3), size: schema.oneOf('s', 'l').nullable().default(null) },
  features: { gate: 'Opens the gate' } });";
    save(&project, "app.config.ts", config);
    let endpoint = "import { defineEndpoint, schema } from 'loyal-server';
export default defineEndpoint({ name: 'get', path: '/get', access: 'public', output: schema.string(),
  handler: ({ settings, features }) => {
    const most: number = settings.most;
    const size: 's' | 'l' | null = settings.size;
    const gate: boolean = features.gate;
    return [most, size, gate].join();
  } });";
    save(&project, "endpoints/get.ts", endpoint);
    let test = "import { expect, test } from 'loyal-server/test';
test('sets', async ({ app }) => {
  await app.set({ most: 4 });
  await app.set({ gate: true, size: 'l' });
  expect((await app.call('get')).output).toBe('4,l,true');
});
test('starts with the defaults', async ({ app }) => {
  expect((await app.call('get')).output).toBe('3,,false');
  // @ts-expect-error
  await expect(app.set({ most: 'a' })).toThrow('most must be');
  // @ts-expect-error
  await expect(app.set({ other: 1 })).toThrow('no setting or feature \"other\"');
  expect((await app.call('get')).output).toBe('3,,false');
});";
    save(&project, "tests/get.test.ts", test);
    let (is_ok, text) = run("test", &project);
    assert!(is_ok, "{text}");
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");

    for (file, code, expected) in [
        (
            "endpoints/get.ts",
            endpoint.replace("settings.most", "settings.least"),
            "endpoints/get.ts:4:",
        ),
        (
            "endpoints/get.ts",
            endpoint.replace("features.gate", "features.door"),
            "endpoints/get.ts:6:",
        ),
        (
            "app.config.ts",
            config.replace(".int().default(3)", ".int()"),
            "settings.most: needs a default",
        ),
    ] {
        save(&project, "endpoints/get.ts", endpoint);
        save(&project, file, &code);
        let (is_ok, text) = run("check", &project);
        assert!(!is_ok && text.contains(expected), "{text}");
    }
}

#[test]
fn users_have_types_and_tests_can_be_anyone() {
    let folder = shop();
    let project = folder.path().join("shop");
    let config = "import { defineApp } from 'loyal-server';
export default defineApp({ name: 'shop', version: '1', roles: ['customer', 'staff'], signIn: { signUp: 'invited', password: true, tokens: true }, features: { gate: 'Opens the gate' },
  scopes: { 'a:read': { access: 'read', description: 'See it' }, 'a:write': { access: 'write', description: 'Change it' } } });";
    save(&project, "app.config.ts", config);
    let endpoint = |name: &str, access: &str, body: &str| {
        let text = format!(
            "import {{ defineEndpoint, schema }} from 'loyal-server';
export default defineEndpoint({{ name: '{name}', path: '/{name}', access: {access}, output: schema.string(),
  handler: ({{ user }}) => {{
    {body}
  }} }});"
        );
        save(&project, &format!("endpoints/{name}.ts"), &text);
    };
    endpoint("anyone", "'public'", "return user?.id ?? 'nobody';");
    endpoint(
        "staff",
        "['staff']",
        "const role: 'customer' | 'staff' = user.role; return role + user.id + user.email;",
    );
    save(
        &project,
        "endpoints/gate.ts",
        "import { defineEndpoint, schema } from 'loyal-server';
export default defineEndpoint({ name: 'gate', path: '/gate', access: 'public', output: schema.boolean(), handler: ({ features }) => features.gate });",
    );
    save(
        &project,
        "endpoints/how.ts",
        "import { defineEndpoint, schema } from 'loyal-server';
export default defineEndpoint({ name: 'how', path: '/how', access: 'public', scope: 'a:read', output: schema.string(),
  handler: ({ user, via }) => { const how: 'browser' | 'token' | 'agent' | null = via; return `${how} ${user?.id ?? 'visitor'}`; } });",
    );
    save(
        &project,
        "endpoints/look.ts",
        "import { defineEndpoint, schema } from 'loyal-server';
export default defineEndpoint({ name: 'look', path: '/look', method: 'GET', access: ['staff'], scope: 'a:read', description: 'Looks around',
  mcp: { expose: true, readOnly: true }, output: schema.object({ via: schema.string(), id: schema.string() }),
  handler: ({ user, via }) => ({ via, id: user.id }) });",
    );
    let test = "import { expect, test } from 'loyal-server/test';
test('opens for some', async ({ app }) => {
  const open = async () => {
    const callers = [app, app.as('customer'), app.as('staff')];
    return Promise.all(callers.map(async (caller) => (await caller.call('gate')).output));
  };
  expect(await open()).toEqual([false, false, false]);
  await app.set({ gate: 'staff' });
  expect(await open()).toEqual([false, false, true]);
  await app.set({ gate: '100%' });
  expect(await open()).toEqual([false, true, true]);
  await app.set({ gate: true });
  expect(await open()).toEqual([true, true, true]);
  // @ts-expect-error
  await expect(app.set({ gate: 'boss' })).toThrow('or a role: customer, staff');
});
test('uses tokens', async ({ app }) => {
  expect((await app.withToken('staff', ['a:read'], 'sam').call('how')).output).toBe('token dev-sam');
  expect((await app.as('staff').call('how')).output).toBe('browser dev-staff');
  expect((await app.call('how')).output).toBe('null visitor');
  expect((await app.withToken('staff', ['a:write']).call('how')).error?.code).toBe('missing_scope');
  expect((await app.withToken('staff', ['a:read']).call('staff')).error?.code).toBe('not_allowed');
  await expect(app.withToken('staff', ['a:other']).call('how')).toThrow('the app has no scope \"a:other\"');
});
test('uses agents', async ({ app }) => {
  const agent = app.agentFor('staff', { scopes: ['a:read'], name: 'sam' });
  const seen: { via: string; id: string } = await agent.call('look');
  expect(seen).toEqual({ via: 'agent', id: 'dev-sam' });
  await expect(app.agentFor('customer', { scopes: ['a:read'] }).call('look')).toThrow('more access would not help');
  await expect(app.agentFor('staff', { scopes: ['a:write'] }).call('look')).toThrow('needs more access: a:write a:read');
  await expect(agent.call('how')).toThrow('There is no tool how');
  await expect(app.agentFor('staff', { scopes: ['a:other'] }).call('look')).toThrow('the app has no scope \"a:other\"');
});
test('is anyone', async ({ app }) => {
  expect((await app.call('anyone')).output).toBe('nobody');
  expect((await app.as('customer').call('anyone')).output).toBe('dev-customer');
  expect((await app.as('staff', 'sam').call('staff')).output).toBe('staffdev-samsam@dev.test');
  expect((await app.as('customer', 'sam').call('staff')).error?.code).toBe('not_allowed');
  // @ts-expect-error
  await expect(app.as('boss').call('anyone')).toThrow('the app has no role \"boss\"');
});";
    save(&project, "tests/users.test.ts", test);
    let (is_ok, text) = run("test", &project);
    assert!(is_ok, "{text}");
    let (is_ok, text) = run("check", &project);
    assert!(
        is_ok && text.contains("  POST   /staff      staff\n"),
        "{text}"
    );

    endpoint("anyone", "'public'", "return user.id;");
    let (is_ok, text) = run("check", &project);
    assert!(
        !is_ok && text.contains("endpoints/anyone.ts:4:12"),
        "{text}"
    );
    endpoint("anyone", "['boss']", "return user.id;");
    let (is_ok, text) = run("check", &project);
    assert!(!is_ok && text.contains("does not have \"boss\""), "{text}");
}

/// `check` reads the types of the built-in Preact, and those of the project's own
/// when it has one.
#[test]
fn front_ends_can_use_preact_without_installing_it() {
    // A new project is set up for it.
    let folder = shop();
    let project = folder.path().join("shop");
    let code = "import { render } from 'preact';
import { useState } from 'preact/hooks';
import { signal } from '@preact/signals';
import { batch } from '@preact/signals-core';
const count = signal(1);
function App() {
  const [name] = useState('a');
  return <input aria-dropeffect='copy' value={name} onInput={(event) => batch(() => (count.value = event.currentTarget.value.length))} />;
}
render(<App />, document.body);
";
    save(&project, "client/main.tsx", code);
    let (is_ok, text) = run("check", &project);
    assert!(is_ok && text.contains("no problems"), "{text}");
    let (is_ok, text) = run("build", &project);
    assert!(is_ok, "{text}");

    save(
        &project,
        "client/main.tsx",
        &code.replace("value={name}", "valeu={name}"),
    );
    let (is_ok, text) = run("check", &project);
    assert!(
        !is_ok && text.contains("Property 'valeu' does not exist"),
        "{text}"
    );

    let raw = "// dangerouslySetInnerHTML is named here only.
document.title = String({ dangerouslySetInnerHTML: 1 });
";
    save(&project, "client/main.tsx", raw);
    let (is_ok, text) = run("check", &project);
    assert!(
        is_ok && text.contains("client/main.tsx:2: dangerouslySetInnerHTML"),
        "{text}"
    );
    assert_eq!(text.matches("makes HTML from text").count(), 1, "{text}");

    // With its own, the built-in types are not used.
    save(
        &project,
        "node_modules/preact/package.json",
        r#"{ "name": "preact", "version": "1.0.0", "main": "index.js", "types": "index.d.ts" }"#,
    );
    save(
        &project,
        "node_modules/preact/index.js",
        "export const own = 1;",
    );
    save(
        &project,
        "node_modules/preact/index.d.ts",
        "export declare const own: 1;",
    );
    save(
        &project,
        "client/main.tsx",
        "import { own } from 'preact';\ndocument.title = String(own);\n",
    );
    let (is_ok, text) = run("check", &project);
    assert!(is_ok, "{text}");
}
