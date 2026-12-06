//! Tiny argument parser shared by `telemetryd`, `tlbench` and `benchmark`.
//! Flags are `--name value` or `--name=value`; a bare `--flag` is a boolean.

use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug, Default)]
pub struct Args {
    flags: HashMap<String, String>,
    positionals: Vec<String>,
}

impl Args {
    pub fn parse<I: IntoIterator<Item = String>>(input: I) -> Args {
        let mut flags = HashMap::new();
        let mut positionals = Vec::new();
        let mut iter = input.into_iter().peekable();

        while let Some(arg) = iter.next() {
            if let Some(rest) = arg.strip_prefix("--") {
                if let Some((name, value)) = rest.split_once('=') {
                    flags.insert(name.to_string(), value.to_string());
                    continue;
                }
                let name = rest.to_string();
                match iter.peek() {
                    Some(next) if !next.starts_with("--") => {
                        flags.insert(name, iter.next().unwrap());
                    }
                    _ => {
                        flags.insert(name, "true".to_string());
                    }
                }
            } else if arg.starts_with('-') && arg.len() > 1 {
                flags.insert(arg.trim_start_matches('-').to_string(), "true".to_string());
            } else {
                positionals.push(arg);
            }
        }

        Args { flags, positionals }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.flags.get(name).map(|s| s.as_str())
    }

    pub fn string(&self, name: &str) -> Option<String> {
        self.get(name).map(|s| s.to_string())
    }

    pub fn has(&self, name: &str) -> bool {
        self.flags.contains_key(name)
    }

    pub fn flag(&self, name: &str) -> bool {
        matches!(self.get(name), Some("true") | Some("1") | Some("yes"))
    }

    pub fn u64(&self, name: &str) -> Result<Option<u64>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(raw) => raw
                .parse()
                .map(Some)
                .map_err(|_| format!("--{name} must be an unsigned integer, got {raw:?}")),
        }
    }

    pub fn usize(&self, name: &str) -> Result<Option<usize>, String> {
        Ok(self.u64(name)?.map(|v| v as usize))
    }

    pub fn f64(&self, name: &str) -> Result<Option<f64>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(raw) => raw
                .parse()
                .map(Some)
                .map_err(|_| format!("--{name} must be a number, got {raw:?}")),
        }
    }

    pub fn duration(&self, name: &str) -> Result<Option<Duration>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(raw) => crate::timeutil::parse_duration(raw).map(Some),
        }
    }

    pub fn positional(&self, index: usize) -> Option<&str> {
        self.positionals.get(index).map(|s| s.as_str())
    }
}

/// Format a duration the way the CLI expects to receive it back.
pub fn format_duration(d: Duration) -> String {
    if d.as_secs() >= 1 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}
