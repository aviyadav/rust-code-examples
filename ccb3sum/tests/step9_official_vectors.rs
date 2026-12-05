mod common;
use common::*;
use std::path::PathBuf;

/// The lengths used by the official test_vectors.json.
const OFFICIAL_LENGTHS: &[usize] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 63, 64, 65, 127, 128, 129, 1023, 1024, 1025, 2048, 2049, 3072, 3073,
    4096, 4097, 5120, 5121, 6144, 6145, 7168, 7169, 8192, 8193, 16384, 31744, 102400,
];

/// Full Step 9 check against the published JSON file, if it has been downloaded
/// (scripts/fetch_test_vectors.sh). Skips with a message otherwise.
#[test]
fn official_test_vectors_json_all_modes_131_bytes() {
    let path = std::env::var("CCB3_TEST_VECTORS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/test_vectors.json")
        });
    if !path.exists() {
        eprintln!(
            "skipping: {} not found; run scripts/fetch_test_vectors.sh",
            path.display()
        );
        return;
    }
    let text = std::fs::read_to_string(&path).expect("read test_vectors.json");
    let v: serde_json::Value = serde_json::from_str(&text)
        .expect("test_vectors.json must be valid JSON (did the download return an error page?)");

    let key_str = v["key"].as_str().expect("JSON field \"key\"");
    // The published file calls this "context_string"; older copies used "context".
    let context = v["context_string"]
        .as_str()
        .or_else(|| v["context"].as_str())
        .expect("JSON field \"context_string\"");

    let key: [u8; 32] = key_str.as_bytes().try_into().expect("key must be 32 bytes");
    assert_eq!(key, *KEY);
    assert_eq!(context, CONTEXT);

    let modes = [
        ("hash", ccb3::Mode::Hash),
        ("keyed_hash", ccb3::Mode::Keyed(key)),
        (
            "derive_key",
            ccb3::Mode::DeriveKey(context.as_bytes().to_vec()),
        ),
    ];

    let cases = v["cases"].as_array().expect("JSON field \"cases\"");
    assert!(!cases.is_empty());
    for case in cases {
        let len = case["input_len"].as_u64().expect("input_len") as usize;
        let data = pattern(len);
        for (field, mode) in &modes {
            let field: &str = *field;
            let expected = case[field]
                .as_str()
                .unwrap_or_else(|| panic!("missing {field} for input_len {len}"));
            assert_eq!(
                expected.len(),
                262,
                "vectors are 131 bytes (input_len {len}, {field})"
            );
            let got = hex(&ccb3::hash(mode, &data, expected.len() / 2));
            assert_eq!(got, expected, "mode {field}, input_len {len}");
            // The 32-byte digest is a prefix of the extended output.
            assert_eq!(&got[..64], &hex(&ccb3::hash(mode, &data, 32)));
        }
    }
    eprintln!("verified {} lengths x 3 modes x 131 bytes", cases.len());
}

/// Equivalent coverage that needs no download: the official Rust implementation
/// is a dev-dependency oracle.
#[test]
fn official_lengths_all_modes_against_reference_crate() {
    let modes = [ccb3::Mode::Hash, keyed_mode(), derive_mode()];
    for &len in OFFICIAL_LENGTHS {
        let data = pattern(len);
        for mode in &modes {
            assert_eq!(
                ccb3::hash(mode, &data, 131),
                official(mode, &data, 131),
                "len {len}"
            );
        }
    }
}

/// The CLI itself, end to end, at the most mistake-prone lengths.
#[test]
fn cli_all_modes_at_boundary_lengths() {
    let dir = tempfile::tempdir().unwrap();
    for &len in &[0usize, 64, 65, 1024, 1025, 3072, 102400] {
        let path = write_file(dir.path(), &format!("v{len}.bin"), &pattern(len));
        let data = pattern(len);

        let plain = run(&["-l", "131", "--no-names", &path], None);
        assert_eq!(
            plain.digest_line(),
            hex(&official(&ccb3::Mode::Hash, &data, 131))
        );

        let keyed = run(&["--keyed", "-l", "131", "--no-names", &path], Some(KEY));
        assert_eq!(
            keyed.digest_line(),
            hex(&official(&keyed_mode(), &data, 131))
        );

        let dk = run(
            &["--derive-key", CONTEXT, "-l", "131", "--no-names", &path],
            None,
        );
        assert_eq!(dk.digest_line(), hex(&official(&derive_mode(), &data, 131)));
    }
}
