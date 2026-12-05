//! `--check`: verify a list of "digest  filename" lines.

use crate::cli::NAME;
use ccb3::hasher::Mode;
use ccb3::hex;
use ccb3::io::{HashOptions, hash_file};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

#[derive(Default)]
pub struct Stats {
    /// Successful verifications (kept for reporting; not printed by default,
    /// matching b3sum's silent-on-success behaviour).
    #[allow(dead_code)]
    pub ok: usize,
    pub failed: usize,
    pub unreadable: usize,
    pub malformed: usize,
}

/// Split a checksum line into (expected digest bytes, file name).
/// Accepts the two-space text form and the " *" binary form.
pub fn parse_line(line: &str) -> Option<(Vec<u8>, &str)> {
    let mut best: Option<usize> = None;
    for sep in ["  ", " *"] {
        if let Some(i) = line.find(sep) {
            best = Some(match best {
                Some(b) if b <= i => b,
                _ => i,
            });
        }
    }
    let i = best?;
    let (h, name) = (&line[..i], &line[i + 2..]);
    if h.len() < 2 || h.len() % 2 != 0 || !hex::is_hex(h) || name.is_empty() {
        return None;
    }
    hex::decode(h).ok().map(|d| (d, name))
}

pub fn run(sources: &[String], mode: &Mode, opts: &HashOptions, quiet: bool, status: bool) -> i32 {
    let mut stats = Stats::default();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    for src in sources {
        let display = if src == "-" {
            "standard input".to_string()
        } else {
            src.clone()
        };
        let reader: Box<dyn BufRead> = if src == "-" {
            Box::new(BufReader::new(io::stdin()))
        } else {
            match File::open(src) {
                Ok(f) => Box::new(BufReader::new(f)),
                Err(e) => {
                    eprintln!("{NAME}: {src}: {e}");
                    stats.unreadable += 1;
                    continue;
                }
            }
        };

        for (idx, line) in reader.lines().enumerate() {
            let line = match line {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("{NAME}: {display}: {e}");
                    stats.unreadable += 1;
                    break;
                }
            };
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() {
                continue;
            }
            let (expected, name) = match parse_line(line) {
                Some(v) => v,
                None => {
                    eprintln!(
                        "{NAME}: {display}:{}: improperly formatted checksum line",
                        idx + 1
                    );
                    stats.malformed += 1;
                    continue;
                }
            };

            let mut o = opts.clone();
            o.length = expected.len();
            match hash_file(Path::new(name), mode, &o) {
                Ok(actual) if actual == expected => {
                    stats.ok += 1;
                    if !quiet && !status {
                        let _ = writeln!(out, "{name}: OK");
                    }
                }
                Ok(_) => {
                    stats.failed += 1;
                    if !status {
                        let _ = writeln!(out, "{name}: FAILED");
                    }
                }
                Err(e) => {
                    stats.unreadable += 1;
                    eprintln!("{NAME}: {name}: {e}");
                    if !status {
                        let _ = writeln!(out, "{name}: FAILED open or read");
                    }
                }
            }
        }
    }
    let _ = out.flush();

    let plural = |n: usize| if n == 1 { "" } else { "s" };
    if stats.failed > 0 {
        eprintln!(
            "{NAME}: WARNING: {} computed checksum{} did NOT match",
            stats.failed,
            plural(stats.failed)
        );
    }
    if stats.unreadable > 0 {
        eprintln!(
            "{NAME}: WARNING: {} listed file{} could not be read",
            stats.unreadable,
            plural(stats.unreadable)
        );
    }
    if stats.malformed > 0 {
        eprintln!(
            "{NAME}: WARNING: {} line{} improperly formatted",
            stats.malformed,
            plural(stats.malformed)
        );
    }
    if stats.failed + stats.unreadable + stats.malformed > 0 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_and_binary_forms() {
        let (d, n) = parse_line("af13  some file.bin").unwrap();
        assert_eq!(d, vec![0xaf, 0x13]);
        assert_eq!(n, "some file.bin");
        let (d, n) = parse_line("af13 *some file.bin").unwrap();
        assert_eq!(d, vec![0xaf, 0x13]);
        assert_eq!(n, "some file.bin");
    }

    #[test]
    fn extended_lengths_are_preserved() {
        let hex = "ab".repeat(131);
        let line = format!("{hex}  f");
        let (d, n) = parse_line(&line).unwrap();
        assert_eq!(d.len(), 131);
        assert_eq!(n, "f");
    }

    #[test]
    fn rejects_malformed_lines() {
        for line in [
            "",
            "no separator here",
            "abc  f", // odd hex length
            "zz  f",  // non-hex
            "af13  ", // empty name
            "af13 single-space-only",
        ] {
            assert!(parse_line(line).is_none(), "accepted {line:?}");
        }
    }

    #[test]
    fn filename_may_contain_spaces() {
        let (_, n) = parse_line("af13  dir with  spaces/file").unwrap();
        assert_eq!(n, "dir with  spaces/file");
    }
}
