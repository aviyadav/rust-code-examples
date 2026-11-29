use clap::Parser;
use regex::{Regex, RegexBuilder};
use std::{
    fs::File,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::ExitCode,
};
use walkdir::WalkDir;

#[derive(Parser)]
#[command(
    name = "filefind",
    about = "Recursively search files for text or a regex"
)]
struct Args {
    /// Interpret the pattern as a regular expression.
    #[arg(long)]
    regex: bool,
    /// Text or regular expression to search for.
    pattern: String,
    /// Directory to search.
    directory: PathBuf,
}

fn search_file(
    path: &Path,
    pattern: &Regex,
) -> io::Result<u64> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut matches = 0;
    for (index, line_result) in reader.lines().enumerate() {
        let line = line_result?;
        if pattern.is_match(&line) {
            println!(
                "{}:{}:{}",
                path.display(),
                index + 1,
                line
            );
            matches += 1;
        }
    }
    Ok(matches)
}

fn run(args: Args) -> ExitCode {
    if !args.directory.is_dir() {
        eprintln!("filefind: directory must exist");
        return ExitCode::from(2);
    }
    let expression = if args.regex {
        args.pattern.clone()
    } else {
        regex::escape(&args.pattern)
    };
    let pattern = match RegexBuilder::new(&expression).build() {
        Ok(pattern) => pattern,
        Err(error) => {
            eprintln!("filefind: invalid pattern: {error}");
            return ExitCode::from(2);
        }
    };
    let mut total_matches = 0_u64;
    let mut had_error = false;
    for entry_result in WalkDir::new(&args.directory) {
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!("filefind: traversal error: {error}");
                had_error = true;
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        match search_file(entry.path(), &pattern) {
            Ok(count) => total_matches += count,
            Err(error) => {
                eprintln!(
                    "filefind: {}: {}",
                    entry.path().display(),
                    error
                );
                had_error = true;
            }
        }
    }
    if total_matches == 0 {
        eprintln!("No matches found.");
    }
    if had_error {
        ExitCode::from(2)
    } else if total_matches > 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn main() -> ExitCode {
    run(Args::parse())
}