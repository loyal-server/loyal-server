//! `my-app logs`: what the server recorded in `telemetry.db`. Works while it runs.

use app_data::Folder;
use app_data::telemetry::{Filter, Line, Recorded, Request, time_of};
use clap::Args;
use runtime::report::{
    duration, kind_name as kind, line_json, now, recorded_json, way_name as way,
};
use runtime::{LogLevel, RequestId, Result, timestamp};

#[derive(Args)]
pub struct Asked {
    /// One request, with all of its lines, by the ID in its answer
    #[arg(long, value_name = "ID")]
    request: Option<String>,
    /// Only the calls of this endpoint
    #[arg(long, value_name = "NAME")]
    endpoint: Option<String>,
    /// Only requests that failed, with a status of 500 or more or an error in their lines
    #[arg(long)]
    errors: bool,
    /// Only what happened since then, such as 30m, 12h or 7d
    #[arg(long, value_name = "TIME")]
    since: Option<String>,
    /// How many requests and lines at most
    #[arg(long, default_value_t = 50)]
    limit: usize,
    /// One JSON object per line, for programs
    #[arg(long)]
    json: bool,
}

pub fn run(data: &Folder, asked: Asked) -> Result<()> {
    let Some(reader) = data.telemetry_reader()? else {
        println!("nothing was recorded yet");
        return Ok(());
    };
    let since_ms = match &asked.since {
        Some(text) => {
            Some(now() - duration(text).ok_or("--since takes a time such as 30m, 12h or 7d")?)
        }
        None => None,
    };
    if let Some(id) = &asked.request {
        let id = RequestId::parse(id).ok_or("that is not the ID of a request")?;
        let id = id.number() as i64;
        let (request, lines) = reader.request(id)?;
        if request.is_none() && lines.is_empty() {
            return Err("no such request was recorded. It may have been deleted already".into());
        }
        match asked.json {
            true => println!("{}", recorded_json(id, request.as_ref(), &lines)),
            false => show_one(id, request.as_ref(), &lines),
        }
        return Ok(());
    }
    let filter = Filter {
        since_ms,
        name: asked.endpoint,
        errors: asked.errors,
        limit: asked.limit.max(1),
    };
    let found = reader.recent(&filter)?;
    for recorded in &found {
        match (recorded, asked.json) {
            (Recorded::Request(request, lines), true) => {
                println!("{}", recorded_json(request.id, Some(request), lines));
            }
            (Recorded::Line(line), true) => println!("{}", line_json(line)),
            (Recorded::Request(request, lines), false) => {
                println!("{}", request_text(request));
                for line in lines {
                    let first = line.message.lines().next().unwrap_or_default();
                    println!("    {}{first}", level(line));
                }
            }
            (Recorded::Line(line), false) => {
                let time = timestamp(time_of(line.id) as u64);
                let first = line.message.lines().next().unwrap_or_default();
                println!("{time}  {}{first}", level(line));
            }
        }
    }
    if found.is_empty() && !asked.json {
        println!("nothing was recorded that matches");
    }
    let dropped = reader.dropped(since_ms.unwrap_or(0))?;
    if dropped > 0 && !asked.json {
        println!(
            "{dropped} entries could not be recorded, since the server was too busy or the disk full"
        );
    }
    Ok(())
}

fn level(line: &Line) -> String {
    match LogLevel::from_number(line.level) {
        LogLevel::Info => String::new(),
        other => format!("{}: ", other.name()),
    }
}

fn request_text(request: &Request) -> String {
    let id = RequestId::from_number(request.id as u64);
    let time = timestamp(time_of(request.id) as u64);
    let error = request
        .error
        .as_deref()
        .map(|code| format!(" {code}"))
        .unwrap_or_default();
    let took = request.took_us as f64 / 1000.0;
    let mut text = format!(
        "{time}  {id}  {} {}  {}{error}  {took:.2} ms",
        request.method, request.name, request.status
    );
    if let Some(user) = &request.user {
        text += &format!("  user {user}");
        if let Some(way) = way(request) {
            text += &format!(" ({way})");
        }
    }
    text
}

fn show_one(id: i64, request: Option<&Request>, lines: &[Line]) {
    match request {
        Some(request) => {
            println!("{}", request_text(request));
            let mut facts = vec![("kind", kind(request.kind).to_string())];
            let mut add = |name, value: Option<String>| {
                if let Some(value) = value {
                    facts.push((name, value));
                }
            };
            let ms = |micros: Option<i64>| {
                micros.map(|micros| format!("{:.2} ms", micros as f64 / 1000.0))
            };
            add("waited for a worker", ms(request.queued_us));
            add("database writes", ms(request.writing_us));
            let mb = |bytes: i64| format!("{:.1} MB", bytes as f64 / 1_048_576.0);
            add("worker's memory", request.memory.map(mb));
            add("bytes in", request.bytes_in.map(|bytes| bytes.to_string()));
            add(
                "bytes out",
                request.bytes_out.map(|bytes| bytes.to_string()),
            );
            add("proxy's ID", request.proxy_id.clone());
            add("agent's grant", request.grant.clone());
            for (name, value) in facts {
                println!("    {name}: {value}");
            }
        }
        None => println!(
            "{}  {}  (the request itself was not recorded)",
            timestamp(time_of(id) as u64),
            RequestId::from_number(id as u64)
        ),
    }
    for line in lines {
        let message = line.message.replace('\n', "\n        ");
        println!("    {}{message}", level(line));
    }
}
