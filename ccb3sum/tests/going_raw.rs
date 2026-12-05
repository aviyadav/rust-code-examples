mod common;
use common::*;

#[test]
fn raw_output_is_the_digest_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "r.bin", &pattern(1025));
    let r = run(&["--raw", &path], None);
    assert!(r.ok(), "{}", r.stderr);
    assert_eq!(r.stdout, official(&ccb3::Mode::Hash, &pattern(1025), 32));
    assert_eq!(r.stdout.len(), 32);
}

#[test]
fn raw_with_extended_length_and_modes() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "r.bin", &pattern(102400));
    let r = run(&["--raw", "-l", "131", &path], None);
    assert_eq!(r.stdout, official(&ccb3::Mode::Hash, &pattern(102400), 131));

    let k = run(&["--raw", "--keyed", &path], Some(KEY));
    assert_eq!(k.stdout, official(&keyed_mode(), &pattern(102400), 32));

    let d = run(&["--raw", "--derive-key", CONTEXT, &path], None);
    assert_eq!(d.stdout, official(&derive_mode(), &pattern(102400), 32));
}

#[test]
fn raw_from_stdin() {
    let r = run(&["--raw"], Some(b"hello world"));
    assert_eq!(r.stdout, official(&ccb3::Mode::Hash, b"hello world", 32));
}

#[test]
fn raw_requires_exactly_one_input() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_file(dir.path(), "a.bin", &pattern(1));
    let b = write_file(dir.path(), "b.bin", &pattern(2));
    let r = run(&["--raw", &a, &b], None);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("exactly one input"));
    assert!(run(&["--raw", "--check", &a], None).code != 0);
}

#[test]
fn raw_zero_length_produces_nothing() {
    let r = run(&["--raw", "-l", "0"], Some(b"x"));
    assert!(r.ok());
    assert!(r.stdout.is_empty());
}
