//! Spike C. `serve` is the server, `worker` is started by it.

mod db;
mod runner;
mod server;
mod wire;

use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;

const USAGE: &str = "usage: spike-layout db <file>
       spike-layout serve --db <file> [--apart] [--fresh] [--port n]
         [--workers n] [--runtimes n] [--overlap n] [--spares n]";

#[derive(Clone)]
pub struct Options {
    pub apart: bool,
    /// Start every request with a new runtime.
    pub fresh: bool,
    pub port: u16,
    pub workers: usize,
    /// Runtimes per worker, each on its own thread.
    pub runtimes: usize,
    /// Calls that may overlap in one runtime.
    pub overlap: usize,
    /// Workers kept loaded, ready to replace a killed one.
    pub spares: usize,
    pub db: String,
}

impl Options {
    fn parse(args: &[String]) -> Self {
        let mut options = Self {
            apart: false,
            fresh: false,
            port: 4000,
            workers: 4,
            runtimes: 1,
            overlap: 1,
            spares: 1,
            db: String::new(),
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().expect(USAGE);
            match arg.as_str() {
                "--apart" => options.apart = true,
                "--fresh" => options.fresh = true,
                "--port" => options.port = value().parse().expect(USAGE),
                "--workers" => options.workers = value().parse().expect(USAGE),
                "--runtimes" => options.runtimes = value().parse().expect(USAGE),
                "--overlap" => options.overlap = value().parse().expect(USAGE),
                "--spares" => options.spares = value().parse().expect(USAGE),
                "--db" => options.db = value().clone(),
                _ => panic!("{USAGE}"),
            }
        }
        assert!(
            !options.fresh || options.overlap == 1,
            "--fresh runs one call at a time"
        );
        options
    }

    /// Only what a worker needs. It is not told where the database is.
    fn runner_args(&self) -> Vec<String> {
        let mut args = vec!["--overlap".into(), self.overlap.to_string()];
        if self.fresh {
            args.push("--fresh".into());
        }
        args
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("db") => db::create(Path::new(&args[1])),
        Some("snapshot") => {
            std::fs::write(&args[1], spike_engine::build_snapshot().unwrap()).unwrap()
        }
        Some("worker") => worker(&args[1], &args[2], Options::parse(&args[3..])),
        Some("serve") => serve(Options::parse(&args[1..])),
        _ => eprintln!("{USAGE}"),
    }
}

fn serve(options: Options) {
    db::set_file(Path::new(&options.db));
    let snapshot = std::env::temp_dir().join(format!("spike-layout-{}", std::process::id()));
    let snapshot = snapshot.to_str().unwrap().to_string();
    let exe = std::env::current_exe().unwrap();
    let built = std::process::Command::new(exe)
        .args(["snapshot", &snapshot])
        .output()
        .unwrap();
    assert!(built.status.success());
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
        .block_on(server::serve(options, snapshot));
}

fn worker(snapshot: &str, sockets: &str, options: Options) {
    let snapshot: &'static [u8] = Box::leak(std::fs::read(snapshot).unwrap().into());
    std::thread::scope(|scope| {
        for fd in sockets.split(',') {
            // SAFETY: the server passed these open sockets to us and to nobody else.
            let stream = unsafe { UnixStream::from_raw_fd(fd.parse().unwrap()) };
            let options = options.clone();
            scope.spawn(move || runner::run_on_socket(options, snapshot, stream));
        }
    });
}
