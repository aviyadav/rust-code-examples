mod common;
use common::*;

const XOF_1025_64: &str = concat!(
    "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
    "f4c4a22b4b399155358a994e52bf255de60035742ec71bd08ac275a1b51cc6bf"
);

#[test]
fn documented_extended_output() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "input_1025.bin", &pattern(1025));
    let r = run(&["-l", "64", "--no-names", &path], None);
    assert!(r.ok(), "{}", r.stderr);
    assert_eq!(r.digest_line(), XOF_1025_64);
    assert_eq!(r.text().trim_end().len(), 128);
}

#[test]
fn partial_final_output_block() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "input_102400.bin", &pattern(102400));
    let r = run(&["-l", "131", "--no-names", &path], None);
    let expect = hex(&official(&ccb3::Mode::Hash, &pattern(102400), 131));
    assert_eq!(r.digest_line(), expect);
    assert_eq!(r.text().trim_end().len(), 262);
}

#[test]
fn short_output_and_long_flag_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "input_64.bin", &pattern(64));
    let expect = hex(&official(&ccb3::Mode::Hash, &pattern(64), 16));
    assert_eq!(
        run(&["--length", "16", "--no-names", &path], None).digest_line(),
        expect
    );
    assert_eq!(
        run(&["--length=16", "--no-names", &path], None).digest_line(),
        expect
    );
    assert_eq!(
        run(&["-l16", "--no-names", &path], None).digest_line(),
        expect
    );
}

#[test]
fn many_lengths_and_prefix_property() {
    for input_len in [0usize, 1, 64, 1024, 1025, 3072, 102400] {
        let data = pattern(input_len);
        let long = ccb3::hash(&ccb3::Mode::Hash, &data, 4096);
        for out_len in [
            0usize, 1, 31, 32, 33, 63, 64, 65, 127, 128, 129, 131, 257, 1000,
        ] {
            let r = run(&["--no-names", "-l", &out_len.to_string()], Some(&data));
            assert!(r.ok(), "{}", r.stderr);
            assert_eq!(
                r.digest_line(),
                hex(&long[..out_len]),
                "in {input_len} out {out_len}"
            );
            assert_eq!(
                r.digest_line(),
                hex(&official(&ccb3::Mode::Hash, &data, out_len))
            );
        }
    }
}

#[test]
fn extended_output_in_keyed_and_derive_modes() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "k.bin", &pattern(5120));
    let keyed = run(&["--keyed", "-l", "131", "--no-names", &path], Some(KEY));
    assert_eq!(
        keyed.digest_line(),
        hex(&official(&keyed_mode(), &pattern(5120), 131))
    );
    let dk = run(
        &["--derive-key", CONTEXT, "-l", "131", "--no-names", &path],
        None,
    );
    assert_eq!(
        dk.digest_line(),
        hex(&official(&derive_mode(), &pattern(5120), 131))
    );
}
