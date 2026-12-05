mod common;
use common::*;

const DERIVED_1025: &str = "effaa245f065fbf82ac186839a249707c3bddf6d3fdda22d1b95a3c970379bcb";

#[test]
fn documented_derive_key_vector() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "input_1025.bin", &pattern(1025));
    let r = run(&["--derive-key", CONTEXT, "--no-names", &path], None);
    assert!(r.ok(), "{}", r.stderr);
    assert_eq!(r.digest_line(), DERIVED_1025);
    if have_b3sum() {
        assert_eq!(
            r.digest_line(),
            b3sum_file(&["--derive-key", CONTEXT, "--no-names"], &path)
        );
    }
}

#[test]
fn derive_key_matches_official_for_many_lengths() {
    for len in [0usize, 1, 64, 65, 1024, 1025, 3073, 102400] {
        let data = pattern(len);
        assert_eq!(
            ccb3::hash(&derive_mode(), &data, 131),
            official(&derive_mode(), &data, 131),
            "len {len}"
        );
    }
}

#[test]
fn different_contexts_and_modes_all_differ() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "d.bin", &pattern(1025));
    let base = run(&["--derive-key", CONTEXT, "--no-names", &path], None).digest_line();
    let other = run(
        &["--derive-key", "another purpose", "--no-names", &path],
        None,
    )
    .digest_line();
    let plain = run(&["--no-names", &path], None).digest_line();
    let keyed = run(&["--keyed", "--no-names", &path], Some(KEY)).digest_line();
    assert_ne!(base, other);
    assert_ne!(base, plain);
    assert_ne!(base, keyed);
    assert_ne!(other, plain);
}

#[test]
fn derive_key_reads_stdin_input() {
    let data = pattern(3072);
    let r = run(&["--no-names", "--derive-key", CONTEXT], Some(&data));
    assert!(r.ok(), "{}", r.stderr);
    assert_eq!(r.digest_line(), hex(&official(&derive_mode(), &data, 32)));
}

#[test]
fn context_may_be_empty_or_long() {
    let data = pattern(1025);
    for ctx in ["", "x", &"long context ".repeat(500)] {
        let mode = ccb3::Mode::DeriveKey(ctx.as_bytes().to_vec());
        assert_eq!(ccb3::hash(&mode, &data, 65), official(&mode, &data, 65));
    }
}
