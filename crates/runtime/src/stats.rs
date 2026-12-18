//! `my-app stats`: for each endpoint, page and the files, what happened in a time.
//! Works while the server runs, a few seconds behind it.

use app_data::Folder;
use app_data::telemetry::{Kind, Summary};
use clap::Args;
use runtime::Result;
use serde_json::{Value, json};

use crate::logs::{duration, now};

#[derive(Args)]
pub struct Asked {
    /// The time to look at, up to now, such as 30m, 12h or 7d
    #[arg(long, value_name = "TIME", default_value = "1h")]
    since: String,
    /// One JSON object per line, for programs
    #[arg(long)]
    json: bool,
}

/// Such as 3.2 ms or 1.5 s.
fn time(micros: f64) -> String {
    match micros {
        micros if micros < 1000.0 => format!("{:.2} ms", micros / 1000.0),
        micros if micros < 100_000.0 => format!("{:.1} ms", micros / 1000.0),
        micros if micros < 1_000_000.0 => format!("{:.0} ms", micros / 1000.0),
        micros => format!("{:.1} s", micros / 1_000_000.0),
    }
}

fn megabytes(bytes: i64) -> String {
    match bytes {
        0 => "-".into(),
        bytes => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

fn name(kind: Kind, name: &str) -> String {
    match (kind, name) {
        (Kind::File, _) => "(files)".into(),
        (Kind::Page, "") => "(pages that are not there)".into(),
        (_, name) => name.into(),
    }
}

pub fn run(data: &Folder, asked: Asked) -> Result<()> {
    let length = duration(&asked.since).ok_or("--since takes a time such as 30m, 12h or 7d")?;
    let since_ms = now() - length;
    let Some(reader) = data.telemetry_reader()? else {
        println!("nothing was recorded yet");
        return Ok(());
    };
    let summaries = reader.summaries(since_ms)?;
    let dropped = reader.dropped(since_ms)?;
    if asked.json {
        for ((kind, found), summary) in &summaries {
            println!("{}", summary_json(*kind, found, summary));
        }
        if dropped > 0 {
            println!("{}", json!({ "dropped": dropped }));
        }
        return Ok(());
    }
    if summaries.is_empty() {
        println!("nothing happened in the last {}", asked.since.trim());
    } else {
        let rows: Vec<[String; 11]> = summaries
            .iter()
            .map(|((kind, found), summary)| row(*kind, found, summary))
            .collect();
        let head = [
            "", "calls", "errors", "refused", "limits", "p50", "p95", "p99", "waited", "writes",
            "memory",
        ]
        .map(String::from);
        let mut widths = [0; 11];
        for row in std::iter::once(&head).chain(&rows) {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().count());
            }
        }
        for row in std::iter::once(&head).chain(&rows) {
            let mut line = format!("{:<1$}", row[0], widths[0]);
            for (cell, width) in row.iter().zip(widths).skip(1) {
                line += &format!("  {cell:>width$}");
            }
            println!("{}", line.trim_end());
        }
    }
    if dropped > 0 {
        println!(
            "{dropped} entries could not be recorded, since the server was too busy or the disk full"
        );
    }
    Ok(())
}

fn row(kind: Kind, found: &str, summary: &Summary) -> [String; 11] {
    let percentile = |share| summary.took.percentile(share).map_or("-".into(), time);
    // On average, for endpoints.
    let average = |micros: i64| match kind {
        Kind::Endpoint => time(micros as f64 / summary.calls.max(1) as f64),
        _ => "-".into(),
    };
    [
        name(kind, found),
        summary.calls.to_string(),
        summary.errors.to_string(),
        summary.refused.to_string(),
        summary.limited.to_string(),
        percentile(0.5),
        percentile(0.95),
        percentile(0.99),
        average(summary.queued_us),
        average(summary.writing_us),
        megabytes(summary.memory),
    ]
}

fn summary_json(kind: Kind, found: &str, summary: &Summary) -> Value {
    let milliseconds = |share| summary.took.percentile(share).map(|micros| micros / 1000.0);
    let calls = summary.calls.max(1) as f64;
    json!({
        "kind": match kind {
            Kind::Endpoint => "endpoint",
            Kind::File => "file",
            Kind::Page => "page",
        },
        "name": found,
        "calls": summary.calls,
        "errors": summary.errors,
        "refused": summary.refused,
        "limits": summary.limited,
        "p50Ms": milliseconds(0.5),
        "p95Ms": milliseconds(0.95),
        "p99Ms": milliseconds(0.99),
        "waitedMs": summary.queued_us as f64 / calls / 1000.0,
        "writingMs": summary.writing_us as f64 / calls / 1000.0,
        "memoryBytes": summary.memory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_short() {
        assert_eq!(time(120.0), "0.12 ms");
        assert_eq!(time(3_250.0), "3.2 ms");
        assert_eq!(time(250_000.0), "250 ms");
        assert_eq!(time(1_500_000.0), "1.5 s");
    }
}
