#![allow(dead_code)]

use ccb3::Mode;
use std::io::Write;
use std::process::{Command, Stdio};

pub const KEY: &[u8; 32] = b"whats the Elvish word for friend";
pub const CONTEXT: &str = "BLAKE3 2019-12-27 16:29:52 test vectors context";

/// The official test-vector input pattern (period 251).
pub fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

pub fn hex(bytes: &[u8]) -> String {
    ccb3::hex::encode(bytes)
}

pub fn keyed_mode() -> Mode {
    Mode::Keyed(*KEY)
}

pub fn derive_mode() -> Mode {
    Mode::DeriveKey(CONTEXT.as_bytes().to_vec())
}

pub struct Run {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub code: i32,
}

impl Run {
    /// The hex digest field of stdout, ignoring any file name.
    pub fn digest(&self) -> String {
        self.text()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    }
    /// stdout split into owned lines (no borrow of a temporary).
    pub fn lines(&self) -> Vec<String> {
        String::from_utf8(self.stdout.clone())
            .expect("utf8 stdout")
            .lines()
            .map(str::to_string)
            .collect()
    }
    pub fn text(&self) -> String {
        String::from_utf8(self.stdout.clone()).expect("utf8 stdout")
    }
    pub fn digest_line(&self) -> String {
        self.text().trim_end().to_string()
    }
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

pub fn run(args: &[&str], stdin: Option<&[u8]>) -> Run {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ccb3sum"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ccb3sum");
    {
        let mut si = child.stdin.take().unwrap();
        if let Some(data) = stdin {
            si.write_all(data).expect("write stdin");
        }
    }
    let out = child.wait_with_output().expect("wait");
    Run {
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        code: out.status.code().unwrap_or(-1),
    }
}

/// Expected output from the official implementation (test oracle).
pub fn official(mode: &Mode, data: &[u8], len: usize) -> Vec<u8> {
    let mut h = match mode {
        Mode::Hash => blake3::Hasher::new(),
        Mode::Keyed(k) => blake3::Hasher::new_keyed(k),
        Mode::DeriveKey(c) => blake3::Hasher::new_derive_key(std::str::from_utf8(c).unwrap()),
    };
    h.update(data);
    let mut out = vec![0u8; len];
    h.finalize_xof().fill(&mut out);
    out
}

pub fn have_b3sum() -> bool {
    Command::new("b3sum")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Digest printed by the official CLI for a file (first field).
pub fn b3sum_file(args: &[&str], path: &str) -> String {
    let out = Command::new("b3sum")
        .args(args)
        .arg(path)
        .output()
        .expect("run b3sum");
    assert!(out.status.success(), "b3sum failed");
    String::from_utf8(out.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

pub fn write_file(dir: &std::path::Path, name: &str, data: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p.to_str().unwrap().to_string()
}
