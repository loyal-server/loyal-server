//! The prebuilt runtime. Serves the app attached to it. HTTP is the bare minimum,
//! and each call starts a sandboxed worker, which is this same file.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, ExitCode, Stdio};

use spike_engine::Engine;
use spike_executable::{App, BUNDLE, SNAPSHOT};

const USAGE: &str = "usage: serve <port> | verify | snapshot <file>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    // Part of building the runtime, not of using it.
    if let ["snapshot", file] = args {
        return Ok(std::fs::write(file, spike_engine::build_snapshot()?)?);
    }
    let app = App::attached()?.ok_or("no app is attached to this runtime")?;
    match args {
        ["serve", port] => serve(app, port.parse()?),
        ["verify"] => {
            for path in app.paths() {
                app.file(path).unwrap()?;
            }
            println!(
                "{}: all {} files are intact",
                app.index.name,
                app.paths().count()
            );
            Ok(())
        }
        ["worker"] => worker(app),
        _ => Err(USAGE.into()),
    }
}

fn serve(app: App, port: u16) -> Result<(), Box<dyn std::error::Error>> {
    // Found now and not on the first call.
    app.file(SNAPSHOT).ok_or("no snapshot")??;
    app.file(BUNDLE).ok_or("no endpoints")??;
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    println!("ready");
    std::thread::scope(|scope| {
        for stream in listener.incoming().flatten() {
            scope.spawn(|| answer(&app, stream));
        }
    });
    Ok(())
}

fn answer(app: &App, mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? <= 2 {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let path = first.split(' ').nth(1).unwrap_or("/");
    let (status, body) = if first.starts_with("POST") {
        let mut input = String::new();
        reader.take(length).read_to_string(&mut input)?;
        let output = call(&input)?;
        match output.status.success() {
            true => (200, output.stdout),
            false => (500, output.stderr),
        }
    } else {
        match app.file(&format!("static{path}")) {
            Some(Ok(bytes)) => {
                write!(
                    stream,
                    "HTTP/1.1 200 \r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                    bytes.len()
                )?;
                return stream.write_all(bytes);
            }
            Some(Err(error)) => (500, error.into_bytes()),
            None => (404, b"not found".to_vec()),
        }
    };
    write!(
        stream,
        "HTTP/1.1 {status} \r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)
}

fn call(input: &str) -> std::io::Result<std::process::Output> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("worker")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(input.as_bytes())?;
    child.wait_with_output()
}

fn worker(app: App) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    spike_engine::use_system_entropy();
    drop(event_loop());
    spike_sandbox::lock_down(Default::default())?;
    // The app is part of this program, so it can be read without file access.
    let snapshot = app.file(SNAPSHOT).ok_or("no snapshot")??;
    let bundle = std::str::from_utf8(app.file(BUNDLE).ok_or("no endpoints")??)?;
    let input = std::io::read_to_string(std::io::stdin())?;
    let output = event_loop().block_on(async {
        let mut engine = Engine::load(bundle, Some(snapshot)).await?;
        engine.call_text(&input).await
    })?;
    println!("{output}");
    Ok(())
}
