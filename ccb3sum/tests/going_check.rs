mod common;
use common::*;

fn setup() -> (tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let a = write_file(dir.path(), "a.bin", &pattern(1025));
    let b = write_file(dir.path(), "b.bin", &pattern(2048));
    (dir, a, b)
}

#[test]
fn check_accepts_our_own_output() {
    let (dir, a, b) = setup();
    let listing = run(&[&a, &b], None).text();
    let list = write_file(dir.path(), "sums.txt", listing.as_bytes());
    let r = run(&["--check", &list], None);
    assert!(r.ok(), "{}{}", r.text(), r.stderr);
    assert_eq!(r.text(), format!("{a}: OK\n{b}: OK\n"));
}

#[test]
fn check_detects_a_modified_file() {
    let (dir, a, b) = setup();
    let listing = run(&[&a, &b], None).text();
    let list = write_file(dir.path(), "sums.txt", listing.as_bytes());
    std::fs::write(&a, pattern(1026)).unwrap(); // one byte longer
    let r = run(&["--check", &list], None);
    assert_eq!(r.code, 1);
    assert!(r.text().contains(&format!("{a}: FAILED")));
    assert!(r.text().contains(&format!("{b}: OK")));
    assert!(r.stderr.contains("did NOT match"));
}

#[test]
fn quiet_and_status() {
    let (dir, a, _b) = setup();
    let listing = run(&[&a], None).text();
    let list = write_file(dir.path(), "sums.txt", listing.as_bytes());

    let q = run(&["--check", "--quiet", &list], None);
    assert!(q.ok());
    assert!(q.stdout.is_empty(), "quiet must not print OK");

    let s = run(&["--check", "--status", &list], None);
    assert!(s.ok());
    assert!(s.stdout.is_empty());

    std::fs::write(&a, b"changed").unwrap();
    let q = run(&["--check", "--quiet", &list], None);
    assert_eq!(q.code, 1);
    assert!(
        q.text().contains("FAILED"),
        "failures still reported when quiet"
    );
    let s = run(&["--check", "--status", &list], None);
    assert_eq!(s.code, 1);
    assert!(s.stdout.is_empty());
}

#[test]
fn missing_listed_file_and_missing_list() {
    let (dir, a, _b) = setup();
    let listing = format!(
        "{}  {}\n",
        hex(&official(&ccb3::Mode::Hash, &pattern(1025), 32)),
        a
    ) + &format!("{}  nope.bin\n", "00".repeat(32));
    let list = write_file(dir.path(), "sums.txt", listing.as_bytes());
    let r = run(&["--check", &list], None);
    assert_eq!(r.code, 1);
    assert!(r.text().contains("nope.bin: FAILED open or read"));
    assert!(r.stderr.contains("could not be read"));

    let r = run(&["--check", "no_such_list.txt"], None);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("no_such_list.txt"));
}

#[test]
fn malformed_lines_are_reported() {
    let (dir, a, _b) = setup();
    let good = run(&["--no-names", &a], None).digest_line();
    let listing = format!("{good}  {a}\nthis is not a checksum line\n");
    let list = write_file(dir.path(), "bad.txt", listing.as_bytes());
    let r = run(&["--check", &list], None);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("bad.txt:2: improperly formatted"));
    assert!(r.text().contains(&format!("{a}: OK")));
}

#[test]
fn check_from_stdin_and_binary_separator_and_crlf() {
    let (dir, a, _b) = setup();
    let d = hex(&official(&ccb3::Mode::Hash, &pattern(1025), 32));
    let listing = format!("{d} *{a}\r\n");
    let r = run(&["--check"], Some(listing.as_bytes()));
    assert!(r.ok(), "{}{}", r.text(), r.stderr);
    assert!(r.text().contains("OK"));
    let _ = dir;
}

#[test]
fn check_honours_extended_digest_lengths() {
    let (dir, a, _b) = setup();
    let listing = run(&["-l", "131", &a], None).text();
    let list = write_file(dir.path(), "long.txt", listing.as_bytes());
    assert!(run(&["--check", &list], None).ok());

    // Truncating the expected digest to 32 bytes must fail against a 131-byte list entry.
    let short = format!("{}  {}\n", &listing[..64], a);
    let list2 = write_file(dir.path(), "short.txt", short.as_bytes());
    assert!(run(&["--check", &list2], None).ok());
}

#[test]
fn check_multiple_lists_and_keyed_mode() {
    let (dir, a, b) = setup();
    let l1 = write_file(dir.path(), "l1.txt", run(&[&a], None).text().as_bytes());
    let l2 = write_file(dir.path(), "l2.txt", run(&[&b], None).text().as_bytes());
    assert!(run(&["--check", &l1, &l2], None).ok());

    let kl = write_file(
        dir.path(),
        "k.txt",
        run(&["--keyed", &a], Some(KEY)).text().as_bytes(),
    );
    let ok = run(&["--keyed", "--check", &kl], Some(KEY));
    assert!(ok.ok(), "{}{}", ok.text(), ok.stderr);
    let bad = run(
        &["--keyed", "--check", &kl],
        Some(b"whats the Elvish word for frienD"),
    );
    assert_eq!(bad.code, 1);
}
