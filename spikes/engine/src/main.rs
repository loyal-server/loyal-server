use std::time::{Duration, Instant};

use spike_engine::{Engine, Error, build_app_snapshot, build_snapshot};

const USAGE: &str = "usage:
  spike-engine run <bundle.js> <json>
  spike-engine snapshot <output>
  spike-engine app-snapshot <bundle.js> <output>
  spike-engine run-app <app snapshot> <json>...     a fresh runtime for each
  spike-engine bench-app <app snapshot> <json>
  spike-engine bench <bundle.js> <json> [snapshot]";

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // Outside the async runtime, since building a snapshot starts its own.
    if let ["snapshot", output] = args.as_slice() {
        return Ok(std::fs::write(output, build_snapshot()?)?);
    }
    if let ["app-snapshot", bundle, output] = args.as_slice() {
        let snapshot = build_app_snapshot(std::fs::read_to_string(bundle)?)?;
        return Ok(std::fs::write(output, snapshot)?);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run(&args))
}

async fn run(args: &[&str]) -> Result<(), Error> {
    if let ["bench-app", snapshot, json] = args {
        let snapshot = Box::leak(std::fs::read(snapshot)?.into());
        return bench_app(snapshot, &serde_json::from_str(json)?).await;
    }
    if let ["run-app", snapshot, inputs @ ..] = args {
        let snapshot: &'static [u8] = Box::leak(std::fs::read(snapshot)?.into());
        for input in inputs {
            let mut engine = Engine::start_app(snapshot, None, |_| {})?;
            println!("{}", engine.call(&serde_json::from_str(input)?).await?);
        }
        return Ok(());
    }
    let (command, path, json, snapshot) = match args {
        [command, path, json] => (*command, path, json, None),
        [command, path, json, file] => (
            *command,
            path,
            json,
            Some(&*Box::leak(std::fs::read(file)?.into())),
        ),
        _ => return Err(USAGE.into()),
    };
    let bundle = std::fs::read_to_string(path)?;
    let input = serde_json::from_str(json)?;
    match command {
        "run" => {
            let mut engine = Engine::load(&bundle, snapshot).await?;
            let output = engine.call(&input).await;
            for line in engine.logs.borrow().lines.iter() {
                eprintln!("log: {line}");
            }
            println!("{}", output?);
        }
        "bench" => bench(&bundle, &input, snapshot).await?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |p: usize| times[(times.len() - 1) * p / 100];
    println!(
        "{name:<28} p50 {:>10.2?}  p99 {:>10.2?}  n={}",
        at(50),
        at(99),
        times.len()
    );
}

async fn bench(
    bundle: &str,
    input: &serde_json::Value,
    snapshot: Option<&'static [u8]>,
) -> Result<(), Error> {
    let mut starts = Vec::new();
    for _ in 0..500 {
        let start = Instant::now();
        Engine::load(bundle, snapshot).await?;
        starts.push(start.elapsed());
    }
    report("start, lock down, load", starts);
    let mut engine = Engine::load(bundle, snapshot).await?;
    let mut calls = Vec::new();
    for _ in 0..100_000 {
        let start = Instant::now();
        engine.call(input).await?;
        calls.push(start.elapsed());
        engine.logs.borrow_mut().clear();
    }
    report("call, reused runtime", calls);
    Ok(())
}

async fn bench_app(snapshot: &'static [u8], input: &serde_json::Value) -> Result<(), Error> {
    let (mut starts, mut calls) = (Vec::new(), Vec::new());
    for _ in 0..500 {
        let start = Instant::now();
        let mut engine = Engine::start_app(snapshot, None, |_| {})?;
        starts.push(start.elapsed());
        engine.call(input).await?;
        calls.push(start.elapsed());
    }
    report("start, app included", starts);
    report("start and first call", calls);
    Ok(())
}
