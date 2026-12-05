mod common;
use common::*;

const EMPTY: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
const A: &str = "17762fddd969a453925d65717ac3eea21320b66b54342fde15128d6caf21215f";
const HELLO: &str = "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24";
const P63: &str = "e9bc37a594daad83be9470df7f7b3798297c3d834ce80ba85d6e207627b7db7b";
const P64: &str = "4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98";

#[test]
fn doc_vectors_from_stdin() {
    for (input, expect) in [
        (&b""[..], EMPTY),
        (&b"a"[..], A),
        (&b"hello world"[..], HELLO),
        (&pattern(63)[..], P63),
        (&pattern(64)[..], P64),
    ] {
        let r = run(&["--no-names"], Some(input));
        assert!(r.ok(), "{}", r.stderr);
        assert_eq!(r.digest_line(), expect);
    }
}

#[test]
fn doc_vectors_from_files() {
    let dir = tempfile::tempdir().unwrap();
    for (i, (len, expect)) in [(63usize, P63), (64, P64)].iter().enumerate() {
        let path = write_file(dir.path(), &format!("input_{len}_{i}.bin"), &pattern(*len));
        let r = run(&[&path], None);
        assert!(r.ok(), "{}", r.stderr);
        assert_eq!(r.text(), format!("{expect}  {path}\n"));
    }
}

#[test]
fn single_block_lengths_match_official_crate() {
    for len in 0..=64usize {
        let data = pattern(len);
        let r = run(&["--no-names"], Some(&data));
        assert_eq!(
            r.digest_line(),
            hex(&official(&ccb3::Mode::Hash, &data, 32)),
            "len {len}"
        );
    }
}

#[test]
fn stdin_default_format_is_digest_dash() {
    // Step 5 behaviour: with no --no-names, stdin is named "-".
    let r = run(&[], Some(b""));
    assert_eq!(r.text(), format!("{EMPTY}  -\n"));
}

#[test]
fn agrees_with_b3sum_when_installed() {
    if !have_b3sum() {
        eprintln!("skipping: b3sum not installed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for len in [0usize, 1, 11, 63, 64] {
        let path = write_file(dir.path(), &format!("s{len}.bin"), &pattern(len));
        let r = run(&["--no-names", &path], None);
        assert_eq!(r.digest_line(), b3sum_file(&["--no-names"], &path));
    }
}
