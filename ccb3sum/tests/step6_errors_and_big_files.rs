mod common;
use common::*;

#[test]
fn missing_file_does_not_stop_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_file(dir.path(), "input_1024.bin", &pattern(1024));
    let b = write_file(dir.path(), "input_2048.bin", &pattern(2048));
    let missing = dir.path().join("does_not_exist.bin");
    let missing = missing.to_str().unwrap();

    let r = run(&[&a, missing, &b], None);
    assert_ne!(r.code, 0, "must exit non-zero");
    assert!(r.stderr.contains("does_not_exist.bin"), "{}", r.stderr);
    let text = r.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "both good files must still be hashed");
    assert!(lines[0].ends_with(&a));
    assert!(lines[1].ends_with(&b));
}

#[test]
fn directory_is_reported_as_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let r = run(&[dir.path().to_str().unwrap()], None);
    assert_ne!(r.code, 0);
    assert!(!r.stderr.is_empty());
}

#[cfg(unix)]
#[test]
fn unreadable_file_is_reported_and_processing_continues() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let secret = write_file(dir.path(), "secret.bin", &pattern(10));
    let good = write_file(dir.path(), "good.bin", &pattern(10));
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&secret).is_ok() {
        eprintln!("skipping: running as root, permissions do not apply");
        return;
    }
    let r = run(&[&secret, &good], None);
    assert_ne!(r.code, 0);
    assert!(r.stderr.contains("secret.bin"));
    assert_eq!(r.text().lines().count(), 1);
    assert!(r.text().contains(&good));
}

#[test]
fn large_file_matches_official_with_and_without_mmap() {
    let dir = tempfile::tempdir().unwrap();
    let len = 8 * 1024 * 1024 + 123; // several thousand chunks, unbalanced tree
    let path = write_file(dir.path(), "big.bin", &pattern(len));
    let expect = hex(&official(&ccb3::Mode::Hash, &pattern(len), 32));
    for extra in [
        vec![],
        vec!["--no-mmap"],
        vec!["--jobs", "1"],
        vec!["--no-simd"],
    ] {
        let mut args = vec!["--no-names"];
        args.extend(extra.iter().copied());
        args.push(&path);
        let r = run(&args, None);
        assert!(r.ok(), "{}", r.stderr);
        assert_eq!(r.digest_line(), expect, "{extra:?}");
    }
}

/// 2 GB check from the challenge. Run with:
///   cargo test --release --test step6_errors_and_big_files -- --ignored
#[test]
#[ignore = "writes a 2 GB file"]
fn two_gigabyte_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.bin");
    {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let zeros = vec![0u8; 1024 * 1024];
        for _ in 0..2000 {
            f.write_all(&zeros).unwrap();
        }
        f.flush().unwrap();
    }
    let p = path.to_str().unwrap();
    let ours = run(&["--no-names", p], None);
    assert!(ours.ok(), "{}", ours.stderr);
    let mut zeros_hasher = blake3::Hasher::new();
    let zeros = vec![0u8; 1024 * 1024];
    for _ in 0..2000 {
        zeros_hasher.update(&zeros);
    }
    assert_eq!(
        ours.digest_line(),
        zeros_hasher.finalize().to_hex().to_string()
    );
    if have_b3sum() {
        assert_eq!(ours.digest_line(), b3sum_file(&["--no-names"], p));
    }
}
