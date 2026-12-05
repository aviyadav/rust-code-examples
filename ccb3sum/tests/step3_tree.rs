mod common;
use common::*;

const P1025: &str = "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444";

#[test]
fn documented_1025_vector() {
    let r = run(&["--no-names"], Some(&pattern(1025)));
    assert_eq!(r.digest_line(), P1025);
}

#[test]
fn tree_shapes_match_official() {
    let dir = tempfile::tempdir().unwrap();
    for len in [
        1025usize, 2048, 2049, 3072, 3073, 4096, 4097, 5120, 5121, 6144, 6145, 7168, 7169, 8192,
        8193, 16384, 31744, 102400,
    ] {
        let data = pattern(len);
        let path = write_file(dir.path(), &format!("input_{len}.bin"), &data);
        let expect = hex(&official(&ccb3::Mode::Hash, &data, 32));
        let r = run(&["--no-names", &path], None);
        assert!(r.ok(), "{}", r.stderr);
        assert_eq!(r.digest_line(), expect, "len {len}");
    }
}

#[test]
fn three_chunks_is_an_unbalanced_tree() {
    // 3072 = 3 full chunks: left subtree 2 chunks, right subtree 1 chunk.
    let data = pattern(3072);
    let expect = official(&ccb3::Mode::Hash, &data, 32);
    assert_eq!(ccb3::hash(&ccb3::Mode::Hash, &data, 32), expect);
    // Also check the reference tree implementation agrees on the shape.
    assert_eq!(
        ccb3::reference::hash(&data, ccb3::consts::IV, 0, 32),
        expect
    );
}

#[test]
fn agrees_with_b3sum_on_trees() {
    if !have_b3sum() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for len in [1025usize, 2049, 3072, 5120, 102400] {
        let path = write_file(dir.path(), &format!("t{len}.bin"), &pattern(len));
        assert_eq!(
            run(&["--no-names", &path], None).digest_line(),
            b3sum_file(&["--no-names"], &path)
        );
    }
}
