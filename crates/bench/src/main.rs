//! Measures a runtime, and finds out whether it became slower than another:
//!
//! `bench new-runtime [old-runtime]`
//!
//! Computers differ too much for fixed numbers, and change from minute to minute.
//! So both run on the same one, taking turns, and only their difference counts.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use app_bundle::{MIGRATIONS, SERVER};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Odd, so that there is one in the middle.
const ROUNDS: usize = 5;
const TIME: Duration = Duration::from_secs(2);
/// Not measured, since the first requests are slower.
const WARM_UP: Duration = Duration::from_millis(300);
/// How much of the old speed the new build must have.
const LEAST_SPEED: f64 = 0.85;
/// How much longer the slowest 1% may take. This varies far more. Differences
/// below `SMALL` do not count.
const MOST_WAIT: f64 = 1.5;
const SMALL: Duration = Duration::from_millis(1);

const APP: &str = "const limits = { perMinute: 10_000_000 };
    const output = { type: 'object', properties: { total: { type: 'integer', minimum: 0, maximum: 1000 } }, required: ['total'], additionalProperties: false };
    const input = { type: 'object', properties: { quantity: { type: 'integer', minimum: 0, maximum: 1000 } }, required: ['quantity'], additionalProperties: false };
    const endpoint = (name, reuse) => [name + '.js', {
      name, path: '/api/' + name, access: 'public', limits, input, output, reuse,
      handler: ({ input }) => ({ total: input.quantity * 250 }),
    }];
    export default { config: { name: 'bench', version: '1' }, endpoints: [endpoint('fresh', false), endpoint('reused', true)] };";

/// Apart from the other one, because older runtimes cannot load it.
const DATA_APP: &str = "const sql = (text, values = []) => ({ [Symbol.for('script-server.sql')]: { text, values } });
    const endpoint = (name, handler) => [name + '.js', {
      name, path: '/api/' + name, access: 'public', limits: { perMinute: 10_000_000 }, output: { type: 'object', properties: {}, additionalProperties: false }, reuse: true,
      db: { read: ['a'], write: ['a'] },
      handler: async ({ db }) => { await handler(db); return {}; },
    }];
    const insert = () => sql('INSERT INTO a (b) VALUES (?)', ['x']);
    export default { config: { name: 'bench', version: '1' }, endpoints: [
      endpoint('read', (db) => db.first(sql('SELECT b FROM a WHERE id = ?', [1]))),
      endpoint('write', (db) => db.run(insert())),
      endpoint('transaction', (db) => db.transaction(async (tx) => { await tx.first(sql('SELECT b FROM a WHERE id = 1')); await tx.run(insert()); })),
    ] };";
const TABLE: &str =
    "CREATE TABLE a (id INTEGER PRIMARY KEY, b TEXT) STRICT; INSERT INTO a (b) VALUES ('x');";

struct Test {
    name: &'static str,
    request: &'static str,
    body: &'static str,
    clients: usize,
}

const TESTS: &[Test] = &[
    Test {
        name: "static file",
        request: "GET /",
        body: "",
        clients: 64,
    },
    Test {
        name: "call",
        request: "POST /api/fresh",
        body: r#"{"quantity":3}"#,
        clients: 2,
    },
    Test {
        name: "call, all busy",
        request: "POST /api/fresh",
        body: r#"{"quantity":3}"#,
        clients: 64,
    },
    Test {
        name: "call with reuse",
        request: "POST /api/reused",
        body: r#"{"quantity":3}"#,
        clients: 64,
    },
];

const DATA_TESTS: &[Test] = &[
    Test {
        name: "read a row",
        request: "POST /api/read",
        body: "",
        clients: 64,
    },
    Test {
        name: "write a row",
        request: "POST /api/write",
        body: "",
        clients: 64,
    },
    Test {
        name: "transaction",
        request: "POST /api/transaction",
        body: "",
        clients: 64,
    },
];

struct Server {
    child: Child,
    address: String,
    _data: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(runtime: &str, bundle: &std::path::Path) -> Result<Self> {
        let data = tempfile::TempDir::new()?;
        let log = data.path().join("log");
        let mut child = Command::new(runtime)
            .args(["serve", "--port", "0"])
            .arg(bundle)
            .env("DATA_DIR", data.path())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log)?)
            .spawn()
            .map_err(|error| format!("{runtime}: {error}"))?;
        let mut line = String::new();
        let stdout = child.stdout.take().ok_or("no output")?;
        BufReader::new(stdout).read_line(&mut line)?;
        let address = line.trim().rsplit_once("http://");
        let address = address.map(|(_, address)| address.to_string());
        let server = Self {
            child,
            address: address.clone().unwrap_or_default(),
            _data: data,
        };
        address.ok_or_else(|| {
            let log = std::fs::read_to_string(log).unwrap_or_default();
            format!("{runtime} did not start: {log}")
        })?;
        Ok(server)
    }
}

/// One client, which sends the next request once it has an answer. Returns how
/// long each took.
async fn client(address: String, request: Vec<u8>, start: Instant) -> Result<Vec<Duration>> {
    let mut stream = TcpStream::connect(&address).await?;
    stream.set_nodelay(true)?;
    let mut times = Vec::new();
    let mut buffer = Vec::new();
    while start.elapsed() < WARM_UP + TIME {
        let begun = Instant::now();
        stream.write_all(&request).await?;
        buffer.clear();
        let mut length = None;
        while length.is_none_or(|length| buffer.len() < length) {
            if stream.read_buf(&mut buffer).await? == 0 {
                return Err("the server closed the connection".into());
            }
            if length.is_none()
                && let Some(end) = buffer.windows(4).position(|end| end == b"\r\n\r\n")
            {
                let head = std::str::from_utf8(&buffer[..end])?.to_ascii_lowercase();
                if !head.starts_with("http/1.1 200") {
                    return Err(format!("the server answered: {head}").into());
                }
                let body = head.split("\r\ncontent-length: ").nth(1);
                let body = body
                    .and_then(|rest| rest.lines().next())
                    .ok_or("no length")?;
                length = Some(end + 4 + body.parse::<usize>()?);
            }
        }
        if begun.duration_since(start) >= WARM_UP {
            times.push(begun.elapsed());
        }
    }
    Ok(times)
}

#[derive(Clone, Copy)]
struct Measured {
    per_second: f64,
    half: Duration,
    /// All but 1% were faster.
    slow: Duration,
}

async fn measure(server: &Server, test: &Test) -> Result<Measured> {
    let request = format!(
        "{} HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
        test.request,
        test.body.len(),
        test.body
    );
    let start = Instant::now();
    let clients: Vec<_> = (0..test.clients)
        .map(|_| {
            let client = client(server.address.clone(), request.clone().into(), start);
            tokio::spawn(client)
        })
        .collect();
    let mut times = Vec::new();
    for client in clients {
        times.extend(client.await??);
    }
    times.sort_unstable();
    let part = |part: f64| times[((times.len() - 1) as f64 * part) as usize];
    if times.is_empty() {
        return Err(format!("{}: nothing finished in time", test.name).into());
    }
    Ok(Measured {
        per_second: times.len() as f64 / TIME.as_secs_f64(),
        half: part(0.5),
        slow: part(0.99),
    })
}

fn middle<T: PartialOrd + Copy>(rounds: &[Measured], value: impl Fn(&Measured) -> T) -> T {
    let mut values: Vec<T> = rounds.iter().map(value).collect();
    values.sort_by(|a, b| a.partial_cmp(b).expect("are numbers"));
    values[values.len() / 2]
}

fn summary(rounds: &[Measured]) -> Measured {
    Measured {
        per_second: middle(rounds, |round| round.per_second),
        half: middle(rounds, |round| round.half),
        slow: middle(rounds, |round| round.slow),
    }
}

/// What became worse, if anything.
fn verdict(new: Measured, old: Measured) -> Option<String> {
    let speed = new.per_second / old.per_second;
    if speed < LEAST_SPEED {
        return Some(format!("{:.0}% slower", (1.0 - speed) * 100.0));
    }
    let wait = new.slow.as_secs_f64() / old.slow.as_secs_f64();
    let is_worse = wait > MOST_WAIT && new.slow > old.slow + SMALL;
    is_worse.then(|| format!("the slowest 1% take {wait:.1} times as long"))
}

fn show(name: &str, which: &str, measured: Measured) {
    let in_ms = |time: Duration| time.as_secs_f64() * 1e3;
    println!(
        "{name:<16} {which:<4} {:>9.0}/s {:>8.2} ms {:>8.2} ms",
        measured.per_second,
        in_ms(measured.half),
        in_ms(measured.slow)
    );
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let runtimes: Vec<String> = std::env::args().skip(1).collect();
    if !matches!(runtimes.len(), 1 | 2) {
        return Err("usage: bench new-runtime [old-runtime]".into());
    }
    let page = "<!doctype html><title>Bench</title><p>A page of the usual size.".repeat(20);
    let save = |files: [(String, Vec<u8>); 2]| -> Result<_> {
        let bundle = tempfile::NamedTempFile::new()?;
        std::fs::write(bundle.path(), app_bundle::pack(&files.into())?)?;
        Ok(bundle)
    };
    let plain = save([
        (SERVER.into(), APP.into()),
        ("client/index.html".into(), page.into()),
    ])?;
    let with_data = save([
        (SERVER.into(), DATA_APP.into()),
        (format!("{MIGRATIONS}20260101000000_a.sql"), TABLE.into()),
    ])?;
    let tests = (TESTS.iter().map(|test| (test, &plain)))
        .chain(DATA_TESTS.iter().map(|test| (test, &with_data)));

    println!(
        "{:<21} {:>11} {:>11} {:>11}",
        "", "requests", "half below", "99% below"
    );
    let mut problems = Vec::new();
    for (test, bundle) in tests {
        let mut rounds = vec![Vec::new(); runtimes.len()];
        for round in 0..ROUNDS {
            // Whoever comes first may have an advantage.
            let mut order: Vec<usize> = (0..runtimes.len()).collect();
            order.rotate_left(round % runtimes.len());
            for index in order {
                let attempt = async {
                    let server = Server::start(&runtimes[index], bundle.path())?;
                    measure(&server, test).await
                };
                match attempt.await {
                    Ok(measured) => rounds[index].push(measured),
                    // It can be from before this was possible.
                    Err(_) if index == 1 => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let new = summary(&rounds[0]);
        show(test.name, "new", new);
        if let Some([]) = rounds.get(1).map(Vec::as_slice) {
            println!("{:<16} old  cannot do this", "");
        } else if let Some(old) = rounds.get(1) {
            let old = summary(old);
            show("", "old", old);
            if let Some(problem) = verdict(new, old) {
                problems.push(format!("{}: {problem}", test.name));
            }
        }
    }
    if problems.is_empty() {
        return Ok(ExitCode::SUCCESS);
    }
    println!("\nslower than before:\n  {}", problems.join("\n  "));
    Ok(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(per_second: f64, slow: u64) -> Measured {
        Measured {
            per_second,
            half: Duration::ZERO,
            slow: Duration::from_micros(slow),
        }
    }

    #[test]
    fn only_clear_differences_count() {
        let old = measured(1000.0, 4000);
        assert_eq!(verdict(measured(900.0, 5500), old), None);
        assert_eq!(verdict(measured(2000.0, 100), old), None);
        let slower = verdict(measured(800.0, 4000), old);
        assert_eq!(slower.as_deref(), Some("20% slower"));
        assert!(verdict(measured(1000.0, 6500), old).is_some());
        // Twice as long, but nobody notices.
        assert_eq!(verdict(measured(1000.0, 400), measured(1000.0, 200)), None);
    }

    #[test]
    fn one_bad_round_does_not_count() {
        let rounds = [5.0, 1.0, 6.0, 7.0, 6.0].map(|speed| measured(speed, 1));
        assert_eq!(summary(&rounds).per_second, 6.0);
    }
}
