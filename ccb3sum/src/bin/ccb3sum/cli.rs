//! Hand-written argument parsing, so the flag semantics match the challenge exactly.

pub const NAME: &str = "ccb3sum";

pub const HELP: &str = "\
Usage: ccb3sum [OPTIONS] [FILE]...

Print BLAKE3 (32-byte by default) checksums. With no FILE, or when FILE is -,
read standard input. Output is lowercase hex, two spaces, then the file name.

Options:
  -l, --length <N>     number of output bytes (default 32, extended output)
      --no-names       print only the digest, omit file names
      --raw            write raw output bytes instead of hex (one input only)
      --keyed          keyed MAC; read the 32-byte key from standard input
      --derive-key <CONTEXT>
                       key derivation mode with the given context string
      --check          read checksum lists and verify them
      --quiet          with --check: do not print OK lines
      --status         with --check: print nothing, use the exit status only
  -j, --jobs <N>       worker threads (default: available parallelism)
      --no-mmap        stream reads instead of memory-mapping files
      --mmap           memory-map files (default)
      --no-simd        disable SIMD chunk parallelism
      --simd           enable SIMD chunk parallelism (default)
  -h, --help           show this help
  -V, --version        show version

Exit status: 0 success, 1 I/O or verification failure, 2 usage error.
";

#[derive(Clone, Debug)]
pub struct Options {
    pub files: Vec<String>,
    pub length: usize,
    pub length_set: bool,
    pub no_names: bool,
    pub raw: bool,
    pub check: bool,
    pub quiet: bool,
    pub status: bool,
    pub keyed: bool,
    pub derive_key: Option<String>,
    pub jobs: usize,
    pub mmap: bool,
    pub simd: bool,
    pub help: bool,
    pub version: bool,
}

pub fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

impl Default for Options {
    fn default() -> Self {
        Options {
            files: Vec::new(),
            length: 32,
            length_set: false,
            no_names: false,
            raw: false,
            check: false,
            quiet: false,
            status: false,
            keyed: false,
            derive_key: None,
            jobs: default_jobs(),
            mmap: true,
            simd: true,
            help: false,
            version: false,
        }
    }
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut i = 0;
    let mut end_of_flags = false;

    macro_rules! value {
        ($flag:expr, $inline:expr) => {
            match $inline.clone() {
                Some(v) => v,
                None => {
                    i += 1;
                    if i >= args.len() {
                        return Err(format!("{} requires a value", $flag));
                    }
                    args[i].clone()
                }
            }
        };
    }

    while i < args.len() {
        let a = &args[i];
        if end_of_flags || a == "-" {
            o.files.push(a.clone());
            i += 1;
            continue;
        }
        if a == "--" {
            end_of_flags = true;
            i += 1;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            macro_rules! no_value {
                () => {
                    if inline.is_some() {
                        return Err(format!("--{name} does not take a value"));
                    }
                };
            }
            match name {
                "length" => {
                    let v = value!("--length", inline);
                    o.length = v
                        .parse()
                        .map_err(|_| format!("invalid --length value: {v}"))?;
                    o.length_set = true;
                }
                "jobs" | "threads" => {
                    let v = value!("--jobs", inline);
                    o.jobs = v
                        .parse()
                        .map_err(|_| format!("invalid --jobs value: {v}"))?;
                }
                "derive-key" => {
                    let v = value!("--derive-key", inline);
                    o.derive_key = Some(v);
                }
                "no-names" => {
                    no_value!();
                    o.no_names = true;
                }
                "raw" => {
                    no_value!();
                    o.raw = true;
                }
                "check" => {
                    no_value!();
                    o.check = true;
                }
                "quiet" => {
                    no_value!();
                    o.quiet = true;
                }
                "status" => {
                    no_value!();
                    o.status = true;
                }
                "keyed" => {
                    no_value!();
                    o.keyed = true;
                }
                "no-mmap" => {
                    no_value!();
                    o.mmap = false;
                }
                "mmap" => {
                    no_value!();
                    o.mmap = true;
                }
                "no-simd" => {
                    no_value!();
                    o.simd = false;
                }
                "simd" => {
                    no_value!();
                    o.simd = true;
                }
                "help" => {
                    no_value!();
                    o.help = true;
                }
                "version" => {
                    no_value!();
                    o.version = true;
                }
                other => return Err(format!("unrecognized option '--{other}'")),
            }
            i += 1;
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            let chars: Vec<char> = a[1..].chars().collect();
            let mut k = 0;
            while k < chars.len() {
                match chars[k] {
                    'l' | 'j' => {
                        let flag = if chars[k] == 'l' {
                            "--length"
                        } else {
                            "--jobs"
                        };
                        let rest: String = chars[k + 1..].iter().collect();
                        let v = if rest.is_empty() {
                            value!(flag, None)
                        } else {
                            rest
                        };
                        let n: usize = v
                            .parse()
                            .map_err(|_| format!("invalid {flag} value: {v}"))?;
                        if chars[k] == 'l' {
                            o.length = n;
                            o.length_set = true;
                        } else {
                            o.jobs = n;
                        }
                        k = chars.len();
                    }
                    'h' => {
                        o.help = true;
                        k += 1;
                    }
                    'V' => {
                        o.version = true;
                        k += 1;
                    }
                    c => return Err(format!("unrecognized option '-{c}'")),
                }
            }
            i += 1;
            continue;
        }
        o.files.push(a.clone());
        i += 1;
    }
    Ok(o)
}

pub fn validate(o: &Options) -> Result<(), String> {
    if o.keyed && o.derive_key.is_some() {
        return Err("--keyed and --derive-key cannot be used together".into());
    }
    if o.raw && o.check {
        return Err("--raw cannot be used with --check".into());
    }
    if o.check && o.no_names {
        return Err("--no-names cannot be used with --check".into());
    }
    if o.check && o.length_set {
        return Err("--length cannot be used with --check (lengths come from the list)".into());
    }
    if (o.quiet || o.status) && !o.check {
        return Err("--quiet and --status require --check".into());
    }
    if o.jobs == 0 {
        return Err("--jobs must be at least 1".into());
    }
    if o.keyed && (o.files.is_empty() || o.files.iter().any(|f| f == "-")) {
        return Err(
            "in --keyed mode the key is read from standard input, so input must be file arguments"
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_ok(args: &[&str]) -> Options {
        let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let o = parse(&v).expect("parse");
        validate(&o).expect("validate");
        o
    }
    fn parse_err(args: &[&str]) -> String {
        let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        match parse(&v) {
            Err(e) => e,
            Ok(o) => validate(&o).expect_err("expected an error"),
        }
    }

    #[test]
    fn defaults() {
        let o = parse_ok(&[]);
        assert_eq!(o.length, 32);
        assert!(o.files.is_empty());
        assert!(o.mmap && o.simd);
        assert!(!o.check && !o.raw);
    }

    #[test]
    fn length_forms() {
        for args in [
            vec!["-l", "64"],
            vec!["-l64"],
            vec!["--length", "64"],
            vec!["--length=64"],
        ] {
            assert_eq!(parse_ok(&args).length, 64, "{args:?}");
        }
        assert_eq!(parse_ok(&["--length", "0"]).length, 0);
        assert!(parse_err(&["--length"]).contains("requires a value"));
        assert!(parse_err(&["-l", "abc"]).contains("invalid"));
    }

    #[test]
    fn files_dash_and_double_dash() {
        let o = parse_ok(&["a", "-", "b"]);
        assert_eq!(o.files, ["a", "-", "b"]);
        let o = parse_ok(&["--", "--raw", "-l"]);
        assert_eq!(o.files, ["--raw", "-l"]);
        assert!(!o.raw);
    }

    #[test]
    fn mode_flags() {
        assert!(parse_ok(&["--keyed", "f"]).keyed);
        assert_eq!(
            parse_ok(&["--derive-key", "ctx", "f"])
                .derive_key
                .as_deref(),
            Some("ctx")
        );
        assert_eq!(
            parse_ok(&["--derive-key=ctx"]).derive_key.as_deref(),
            Some("ctx")
        );
        assert!(parse_err(&["--keyed", "--derive-key", "c"]).contains("cannot be used together"));
        assert!(parse_err(&["--keyed"]).contains("standard input"));
        assert!(parse_err(&["--keyed", "-"]).contains("standard input"));
    }

    #[test]
    fn incompatible_combinations() {
        assert!(parse_err(&["--raw", "--check"]).contains("--raw"));
        assert!(parse_err(&["--no-names", "--check"]).contains("--no-names"));
        assert!(parse_err(&["--check", "-l", "8"]).contains("--length"));
        assert!(parse_err(&["--quiet"]).contains("--check"));
        assert!(parse_err(&["--jobs", "0"]).contains("at least 1"));
        assert!(parse_err(&["--nope"]).contains("unrecognized"));
        assert!(parse_err(&["-Z"]).contains("unrecognized"));
        assert!(parse_err(&["--raw=1"]).contains("does not take a value"));
    }

    #[test]
    fn toggles_and_jobs() {
        let o = parse_ok(&["--no-mmap", "--no-simd", "-j", "3"]);
        assert!(!o.mmap && !o.simd);
        assert_eq!(o.jobs, 3);
        assert_eq!(parse_ok(&["-j2"]).jobs, 2);
        assert!(parse_ok(&["--mmap", "--simd"]).mmap);
        assert!(parse_ok(&["-h"]).help);
        assert!(parse_ok(&["-V"]).version);
    }
}
