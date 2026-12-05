mod common;
use common::*;

#[test]
fn block_and_chunk_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    for len in [
        1usize, 2, 63, 64, 65, 127, 128, 129, 255, 256, 511, 512, 1023, 1024,
    ] {
        let data = pattern(len);
        let path = write_file(dir.path(), &format!("input_{len}.bin"), &data);
        let expect = hex(&official(&ccb3::Mode::Hash, &data, 32));

        let file = run(&["--no-names", &path], None);
        assert!(file.ok(), "{}", file.stderr);
        assert_eq!(file.digest_line(), expect, "file len {len}");

        let stdin = run(&["--no-names"], Some(&data));
        assert_eq!(stdin.digest_line(), expect, "stdin len {len}");
    }
}

#[test]
fn every_length_up_to_two_chunks_plus_a_bit() {
    // Library level, so this stays fast without spawning thousands of processes.
    for len in 0..=2100usize {
        let data = pattern(len);
        assert_eq!(
            ccb3::hash(&ccb3::Mode::Hash, &data, 32),
            official(&ccb3::Mode::Hash, &data, 32),
            "len {len}"
        );
    }
}

#[test]
fn agrees_with_b3sum_at_boundaries() {
    if !have_b3sum() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for len in [65usize, 127, 128, 129, 1023, 1024] {
        let path = write_file(dir.path(), &format!("b{len}.bin"), &pattern(len));
        assert_eq!(
            run(&["--no-names", &path], None).digest_line(),
            b3sum_file(&["--no-names"], &path),
            "len {len}"
        );
    }
}
