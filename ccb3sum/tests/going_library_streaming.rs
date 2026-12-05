mod common;
use ccb3::{Hasher, Mode};
use common::*;

#[test]
fn odd_update_splits_match_one_shot() {
    let data = pattern(1024 * 40 + 17);
    for mode in [Mode::Hash, keyed_mode(), derive_mode()] {
        let expect = official(&mode, &data, 131);
        for split in [1usize, 3, 64, 65, 1023, 1024, 1025, 8192] {
            let mut h = mode.hasher();
            for part in data.chunks(split) {
                h.update(part);
            }
            assert_eq!(h.finalize_bytes(131), expect, "split {split}");
        }
    }
}

#[test]
fn write_trait_and_io_copy() {
    let data = pattern(1024 * 33 + 1);
    let mut h = Hasher::new();
    std::io::copy(&mut &data[..], &mut h).unwrap();
    assert_eq!(h.finalize_bytes(64), official(&Mode::Hash, &data, 64));
    assert_eq!(h.count(), data.len() as u64);
}

#[test]
fn finalize_is_repeatable_and_non_consuming() {
    let data = pattern(20_000);
    let mut h = Hasher::new();
    h.update(&data[..10_000]);
    let a = h.finalize_bytes(131);
    let b = h.finalize_bytes(131);
    assert_eq!(a, b);
    h.update(&data[10_000..]);
    assert_eq!(h.finalize_bytes(131), official(&Mode::Hash, &data, 131));
}

#[test]
fn reset_and_reuse() {
    let mut h = Hasher::new_keyed(KEY);
    h.update(&pattern(9999));
    h.reset();
    h.update(&pattern(1025));
    assert_eq!(
        h.finalize_bytes(131),
        official(&keyed_mode(), &pattern(1025), 131)
    );
}

#[test]
fn xof_fill_in_two_calls_matches_one_call() {
    let data = pattern(1025);
    let mut h = Hasher::new();
    h.update(&data);
    let out = h.finalize();
    let mut whole = vec![0u8; 1000];
    out.fill(&mut whole);
    let mut first = vec![0u8; 131];
    out.fill(&mut first);
    assert_eq!(first, whole[..131]);
}

#[test]
fn reference_implementation_agrees_with_optimised_one() {
    for len in [0usize, 63, 64, 65, 1024, 1025, 3072, 5120, 102400] {
        let data = pattern(len);
        for mode in [Mode::Hash, keyed_mode(), derive_mode()] {
            let (key, flags) = mode.key_and_flags();
            assert_eq!(
                ccb3::reference::hash(&data, key, flags, 131),
                ccb3::hash(&mode, &data, 131),
                "len {len}"
            );
        }
    }
}
