mod common;
use common::*;

fn digest(args: &[&str]) -> String {
    let r = run(args, None);
    assert!(r.ok(), "{}", r.stderr);
    r.digest_line()
}

#[test]
fn thread_counts_do_not_change_results() {
    let dir = tempfile::tempdir().unwrap();
    for len in [1025usize, 3072, 102400, 1024 * 1024 + 7] {
        let path = write_file(dir.path(), &format!("p{len}.bin"), &pattern(len));
        let expect = hex(&official(&ccb3::Mode::Hash, &pattern(len), 131));
        for jobs in ["1", "2", "4", "8"] {
            for mmap in ["--mmap", "--no-mmap"] {
                assert_eq!(
                    digest(&["-l", "131", "--no-names", "--jobs", jobs, mmap, &path]),
                    expect,
                    "len {len} jobs {jobs} {mmap}"
                );
            }
        }
    }
}

#[test]
fn simd_on_and_off_agree() {
    let dir = tempfile::tempdir().unwrap();
    for len in [0usize, 1024, 8 * 1024, 102400, 512 * 1024 + 3] {
        let path = write_file(dir.path(), &format!("s{len}.bin"), &pattern(len));
        let expect = hex(&official(&ccb3::Mode::Hash, &pattern(len), 131));
        assert_eq!(
            digest(&["-l", "131", "--no-names", "--no-simd", &path]),
            expect
        );
        assert_eq!(
            digest(&["-l", "131", "--no-names", "--simd", &path]),
            expect
        );
        assert_eq!(
            digest(&[
                "-l",
                "131",
                "--no-names",
                "--no-simd",
                "--no-mmap",
                "--jobs",
                "1",
                &path
            ]),
            expect
        );
    }
}

#[test]
fn mmap_and_streaming_agree_on_awkward_sizes() {
    let dir = tempfile::tempdir().unwrap();
    for len in [
        0usize,
        1,
        63,
        64,
        1023,
        1024,
        1025,
        16 * 1024,
        16 * 1024 + 1,
        300_000,
    ] {
        let path = write_file(dir.path(), &format!("m{len}.bin"), &pattern(len));
        let expect = hex(&official(&ccb3::Mode::Hash, &pattern(len), 32));
        assert_eq!(
            digest(&["--no-names", "--mmap", &path]),
            expect,
            "mmap len {len}"
        );
        assert_eq!(
            digest(&["--no-names", "--no-mmap", &path]),
            expect,
            "stream len {len}"
        );
    }
}

#[test]
fn keyed_and_derive_key_parallel_and_simd() {
    let dir = tempfile::tempdir().unwrap();
    let len = 1024 * 1024 + 1025;
    let path = write_file(dir.path(), "k.bin", &pattern(len));
    let keyed_expect = hex(&official(&keyed_mode(), &pattern(len), 131));
    let derive_expect = hex(&official(&derive_mode(), &pattern(len), 131));
    for extra in [
        vec!["--jobs", "4"],
        vec!["--no-simd", "--no-mmap", "--jobs", "1"],
    ] {
        let mut args = vec!["--keyed", "-l", "131", "--no-names"];
        args.extend(extra.iter().copied());
        args.push(&path);
        let r = run(&args, Some(KEY));
        assert_eq!(r.digest_line(), keyed_expect, "{extra:?}");

        let mut args = vec!["--derive-key", CONTEXT, "-l", "131", "--no-names"];
        args.extend(extra.iter().copied());
        args.push(&path);
        assert_eq!(digest(&args), derive_expect, "{extra:?}");
    }
}

#[test]
fn library_dispatch_matches_scalar_for_all_modes() {
    use ccb3::Dispatch;
    for len in [4 * 1024usize, 8 * 1024, 9 * 1024 + 5, 100 * 1024] {
        let data = pattern(len);
        for mode in [ccb3::Mode::Hash, keyed_mode(), derive_mode()] {
            let mut wide = mode.hasher();
            wide.update_with(&data, &Dispatch::detect(true));
            let mut scalar = mode.hasher();
            scalar.update_with(&data, &Dispatch::scalar());
            assert_eq!(wide.finalize_bytes(131), scalar.finalize_bytes(131));
            assert_eq!(wide.finalize_bytes(131), official(&mode, &data, 131));
        }
    }
}
