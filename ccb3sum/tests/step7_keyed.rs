mod common;
use common::*;

const KEYED_1025: &str = "357dc55de0c7e382c900fd6e320acc04146be01db6a8ce7210b7189bd664ea69";

#[test]
fn documented_keyed_vector() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "input_1025.bin", &pattern(1025));
    let r = run(&["--keyed", "--no-names", &path], Some(KEY));
    assert!(r.ok(), "{}", r.stderr);
    assert_eq!(r.digest_line(), KEYED_1025);
    if have_b3sum() {
        let out = std::process::Command::new("b3sum")
            .args(["--keyed", "--no-names", &path])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        let mut child = out;
        child.stdin.as_mut().unwrap().write_all(KEY).unwrap();
        let o = child.wait_with_output().unwrap();
        assert_eq!(String::from_utf8(o.stdout).unwrap().trim_end(), KEYED_1025);
    }
}

#[test]
fn keyed_matches_official_for_many_lengths() {
    for len in [0usize, 1, 64, 65, 1024, 1025, 3072, 5120, 102400] {
        let data = pattern(len);
        assert_eq!(
            ccb3::hash(&keyed_mode(), &data, 131),
            official(&keyed_mode(), &data, 131),
            "len {len}"
        );
    }
}

#[test]
fn different_key_gives_different_digest() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "k.bin", &pattern(1025));
    let a = run(&["--keyed", "--no-names", &path], Some(KEY));
    let other = b"whats the Elvish word for frienD";
    let b = run(&["--keyed", "--no-names", &path], Some(other));
    assert!(a.ok() && b.ok());
    assert_ne!(a.digest_line(), b.digest_line());
    let plain = run(&["--no-names", &path], None);
    assert_ne!(a.digest_line(), plain.digest_line());
}

#[test]
fn wrong_key_lengths_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "k.bin", &pattern(1025));
    for key in [&b""[..], &b"too short"[..], &[0u8; 31][..], &[0u8; 33][..]] {
        let r = run(&["--keyed", &path], Some(key));
        assert_ne!(r.code, 0, "key len {} accepted", key.len());
        assert!(r.stderr.contains("32 bytes"), "{}", r.stderr);
        assert!(r.stdout.is_empty());
    }
}

#[test]
fn keyed_mode_rejects_stdin_input() {
    assert_ne!(run(&["--keyed"], Some(KEY)).code, 0);
    assert_ne!(run(&["--keyed", "-"], Some(KEY)).code, 0);
}
