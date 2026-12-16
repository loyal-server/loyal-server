//! Runs attacks beside steady good traffic and checks that only the attacks fail.

use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use spike_limits::attacks::{ATTACKS, Expect, bundle, saved_bundle};
use spike_limits::{Failure, Limited, Limits};

const GOOD: &str = include_str!("../../engine/fixtures/orders.create.js");
const USAGE: &str = "usage: spike-limits list | attack <name> | soak <count> | bench
       SPIKE_SAVED=1 starts every runtime from an app saved in its snapshot
       SPIKE_SANDBOX=full locks the process down first (Linux, no memory figures)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let attacks: Vec<_> = match args.as_slice() {
        ["snapshot", file] => {
            let snapshot = match saved() {
                true => spike_engine::build_app_snapshot(saved_bundle(GOOD)),
                false => spike_engine::build_snapshot(),
            };
            std::fs::write(file, snapshot.unwrap()).unwrap();
            return ExitCode::SUCCESS;
        }
        ["list"] => {
            ATTACKS.iter().for_each(|(name, ..)| println!("{name}"));
            return ExitCode::SUCCESS;
        }
        ["bench"] => {
            block_on(bench(snapshot()));
            return ExitCode::SUCCESS;
        }
        ["attack", name] => ATTACKS.iter().filter(|a| a.0 == *name).copied().collect(),
        ["soak", count] => {
            let count = count.parse().expect(USAGE);
            ATTACKS
                .iter()
                .filter(|a| a.1 != Expect::KillOnly)
                .cycle()
                .take(count)
                .copied()
                .collect()
        }
        _ => Vec::new(),
    };
    if attacks.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    }
    run(&attacks)
}

fn saved() -> bool {
    std::env::var_os("SPIKE_SAVED").is_some()
}

async fn load(bundle: &str, snapshot: &'static [u8]) -> Result<Limited, Failure> {
    match saved() {
        true => Limited::start_app(snapshot, Limits::default(), None).await,
        false => Limited::load(bundle, Some(snapshot), Limits::default()).await,
    }
}

/// V8 does not allow building a snapshot in the process that uses it.
fn snapshot() -> &'static [u8] {
    let file = std::env::temp_dir().join(format!("spike-limits-{}", std::process::id()));
    let exe = std::env::current_exe().unwrap();
    let built = Command::new(exe)
        .arg("snapshot")
        .arg(&file)
        .output()
        .unwrap();
    assert!(built.status.success());
    let bytes = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    if let Ok(level) = std::env::var("SPIKE_SANDBOX") {
        let level = spike_sandbox::Level::parse(&level).expect(USAGE);
        spike_engine::use_system_entropy();
        // Lets Tokio open the one socket pair it needs.
        block_on(async {});
        spike_sandbox::lock_down(level).unwrap();
    }
    Box::leak(bytes.into())
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(future)
}

fn memory_mb() -> u64 {
    let pid = std::process::id().to_string();
    let Ok(output) = Command::new("ps").args(["-o", "rss=", "-p", &pid]).output() else {
        return 0;
    };
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        / 1024
}

/// What the limits cost a well-behaved endpoint.
async fn bench(snapshot: &'static [u8]) {
    let input = json!({ "sku": "A1", "quantity": 3 });
    let median = |mut times: Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    let mut starts = Vec::new();
    for _ in 0..500 {
        let start = Instant::now();
        Limited::load(GOOD, Some(snapshot), Limits::default())
            .await
            .unwrap();
        starts.push(start.elapsed());
    }
    // One after the other: two live runtimes on one thread make V8 panic.
    let (mut with, mut without) = (Vec::new(), Vec::new());
    let mut limited = Limited::load(GOOD, Some(snapshot), Limits::default())
        .await
        .unwrap();
    for _ in 0..50_000 {
        let start = Instant::now();
        limited.call(&input).await.unwrap();
        with.push(start.elapsed());
    }
    drop(limited);
    let mut plain = spike_engine::Engine::load(GOOD, Some(snapshot))
        .await
        .unwrap();
    for _ in 0..50_000 {
        let start = Instant::now();
        plain.call(&input).await.unwrap();
        without.push(start.elapsed());
    }
    drop(plain);
    println!(
        "start with limits {:?}; call with limits {:?}, without {:?}",
        median(starts),
        median(with),
        median(without)
    );
}

fn run(attacks: &[(&'static str, Expect, &'static str)]) -> ExitCode {
    let snapshot = snapshot();
    let stop = AtomicBool::new(false);
    let (good, bad, slowest) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let (next, wrong, peak) = (AtomicUsize::new(0), AtomicU64::new(0), AtomicU64::new(0));

    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                block_on(async {
                    let mut app = load(GOOD, snapshot).await.unwrap();
                    while !stop.load(Ordering::Relaxed) {
                        let start = Instant::now();
                        let input = json!({ "sku": "A1", "quantity": 3, "delay": 1 });
                        match app.call(&input).await {
                            Ok(output) if output["total"] == 750 => {
                                good.fetch_add(1, Ordering::Relaxed)
                            }
                            other => {
                                eprintln!("good request failed: {other:?}");
                                bad.fetch_add(1, Ordering::Relaxed)
                            }
                        };
                        slowest.fetch_max(start.elapsed().as_micros() as u64, Ordering::Relaxed);
                    }
                })
            });
        }
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                peak.fetch_max(memory_mb(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let attackers: Vec<_> = (0..4.min(attacks.len()))
            .map(|_| {
                scope.spawn(|| {
                    while let Some((name, expect, body)) =
                        attacks.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        let start = Instant::now();
                        let result = block_on(async {
                            let mut app = load(&bundle(body), snapshot).await?;
                            app.call(&json!({ "attack": name })).await
                        });
                        let took = start.elapsed();
                        let ok = result
                            .as_ref()
                            .is_err_and(|failure| expect.matches(failure));
                        if !ok || took > Duration::from_secs(2) {
                            wrong.fetch_add(1, Ordering::Relaxed);
                        }
                        if !ok || attacks.len() == 1 || took > Duration::from_secs(2) {
                            let text = match result {
                                Ok(value) => format!(
                                    "finished: {}",
                                    value.to_string().chars().take(60).collect::<String>()
                                ),
                                Err(Failure::App(error)) => format!(
                                    "error: {}",
                                    error
                                        .chars()
                                        .take(80)
                                        .collect::<String>()
                                        .replace('\n', " ")
                                ),
                                Err(other) => format!("{other:?}"),
                            };
                            println!("{name:<18} {took:>8.0?}  {text}");
                        }
                    }
                })
            })
            .collect();
        attackers
            .into_iter()
            .for_each(|attacker| attacker.join().unwrap());
        stop.store(true, Ordering::Relaxed);
    });

    let get = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
    println!(
        "attacks {}, wrong {}; good {}, failed {}, slowest {} ms; memory peak {} MB, end {} MB",
        attacks.len(),
        get(&wrong),
        get(&good),
        get(&bad),
        get(&slowest) / 1000,
        get(&peak),
        memory_mb()
    );
    if get(&wrong) + get(&bad) == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
