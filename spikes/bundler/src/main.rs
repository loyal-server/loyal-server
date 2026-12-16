//! `spike-bundler <project> <output folder>`

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [project, output] = args.as_slice() else {
        eprintln!("usage: spike-bundler <project> <output folder>");
        return ExitCode::FAILURE;
    };
    let (project, output) = (Path::new(project), Path::new(output));
    for half in ["endpoints", "client"] {
        let start = Instant::now();
        let result = match half {
            "client" => spike_bundler::client(project).await,
            _ => spike_bundler::endpoints(project).await,
        };
        let took = start.elapsed();
        match result {
            Ok(files) => {
                std::fs::create_dir_all(output).unwrap();
                println!("{half}: {took:.1?}");
                for file in files {
                    println!("  {:<28} {:>9} bytes", file.name, file.bytes.len());
                    std::fs::write(output.join(file.name), file.bytes).unwrap();
                }
            }
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}
