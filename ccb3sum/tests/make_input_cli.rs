use std::process::Command;

fn make_input(len: usize) -> Vec<u8> {
    let out = Command::new(env!("CARGO_BIN_EXE_make_input"))
        .arg(len.to_string())
        .output()
        .expect("run make_input");
    assert!(out.status.success());
    out.stdout
}

#[test]
fn pattern_is_zero_to_250_repeating() {
    for len in [0usize, 1, 250, 251, 252, 502, 1025, 102400] {
        let got = make_input(len);
        assert_eq!(got.len(), len);
        for (i, b) in got.iter().enumerate() {
            assert_eq!(*b, (i % 251) as u8, "len {len} index {i}");
        }
    }
}

#[test]
fn missing_argument_is_a_usage_error() {
    let out = Command::new(env!("CARGO_BIN_EXE_make_input"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
