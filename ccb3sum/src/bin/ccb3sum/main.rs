mod check;
mod cli;

use ccb3::hasher::Mode;
use ccb3::hex;
use ccb3::io::{HashOptions, hash_file, hash_stdin};
use ccb3::simd::Dispatch;
use ccb3::tree;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

fn main() {
    std::process::exit(run());
}

fn usage_error(msg: &str) -> i32 {
    eprintln!("{}: {}", cli::NAME, msg);
    eprintln!("Try '{} --help' for more information.", cli::NAME);
    2
}

fn write_error(e: io::Error) -> i32 {
    if e.kind() == io::ErrorKind::BrokenPipe {
        return 0; // downstream consumer went away, e.g. `| head`
    }
    eprintln!("{}: write error: {}", cli::NAME, e);
    1
}

fn read_key() -> Result<[u8; 32], String> {
    let mut buf = [0u8; 33];
    let mut n = 0;
    let mut stdin = io::stdin().lock();
    while n < buf.len() {
        match stdin.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("could not read key from standard input: {e}")),
        }
    }
    if n != 32 {
        return Err(format!(
            "invalid key length: expected exactly 32 bytes on standard input, got {n}"
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&buf[..32]);
    Ok(key)
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match cli::parse(&args) {
        Ok(o) => o,
        Err(e) => return usage_error(&e),
    };
    if opts.help {
        print!("{}", cli::HELP);
        return 0;
    }
    if opts.version {
        println!("{} {}", cli::NAME, env!("CARGO_PKG_VERSION"));
        return 0;
    }
    if let Err(e) = cli::validate(&opts) {
        return usage_error(&e);
    }

    tree::init_global_pool(opts.jobs);

    let mode = if opts.keyed {
        match read_key() {
            Ok(k) => Mode::Keyed(k),
            Err(e) => {
                eprintln!("{}: {}", cli::NAME, e);
                return 1;
            }
        }
    } else if let Some(ctx) = &opts.derive_key {
        Mode::DeriveKey(ctx.clone().into_bytes())
    } else {
        Mode::Hash
    };

    let hopts = HashOptions {
        length: opts.length,
        dispatch: Dispatch::detect(opts.simd),
        parallel: opts.jobs > 1,
        mmap: opts.mmap,
        ..HashOptions::default()
    };

    let sources: Vec<String> = if opts.files.is_empty() {
        vec!["-".to_string()]
    } else {
        opts.files.clone()
    };

    if opts.check {
        return check::run(&sources, &mode, &hopts, opts.quiet, opts.status);
    }
    if opts.raw && sources.len() != 1 {
        return usage_error("--raw requires exactly one input");
    }

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut failed = false;

    for name in &sources {
        let result = if name == "-" {
            hash_stdin(&mode, &hopts)
        } else {
            hash_file(Path::new(name), &mode, &hopts)
        };
        match result {
            Ok(bytes) => {
                let r = if opts.raw {
                    out.write_all(&bytes)
                } else if opts.no_names {
                    writeln!(out, "{}", hex::encode(&bytes))
                } else {
                    writeln!(out, "{}  {}", hex::encode(&bytes), name)
                };
                if let Err(e) = r {
                    return write_error(e);
                }
            }
            Err(e) => {
                eprintln!("{}: {}: {}", cli::NAME, name, e);
                failed = true; // Step 6: keep going, fail at the end.
            }
        }
    }
    if let Err(e) = out.flush() {
        return write_error(e);
    }
    if failed { 1 } else { 0 }
}
