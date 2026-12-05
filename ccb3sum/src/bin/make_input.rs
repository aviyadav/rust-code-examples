//! Write the official test pattern: 0,1,2,...,250,0,1,... for LENGTH bytes.
//! Usage: make_input 1025 > input_1025.bin

use std::io::{self, BufWriter, Write};

fn main() {
    let len: usize = match std::env::args().nth(1).and_then(|a| a.parse().ok()) {
        Some(n) => n,
        None => {
            eprintln!("usage: make_input LENGTH > file");
            std::process::exit(2);
        }
    };
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut buf = [0u8; 8192];
    let mut written = 0usize;
    while written < len {
        let n = (len - written).min(buf.len());
        for j in 0..n {
            buf[j] = ((written + j) % 251) as u8;
        }
        if let Err(e) = out.write_all(&buf[..n]) {
            if e.kind() == io::ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
            eprintln!("make_input: {e}");
            std::process::exit(1);
        }
        written += n;
    }
    if let Err(e) = out.flush() {
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("make_input: {e}");
            std::process::exit(1);
        }
    }
}
