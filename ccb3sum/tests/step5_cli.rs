mod common;
use common::*;

#[test]
fn multiple_files_one_line_each() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_file(dir.path(), "input_1025.bin", &pattern(1025));
    let b = write_file(dir.path(), "input_2048.bin", &pattern(2048));
    let r = run(&[&a, &b], None);
    assert!(r.ok(), "{}", r.stderr);
    let text = r.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        format!(
            "{}  {}",
            hex(&official(&ccb3::Mode::Hash, &pattern(1025), 32)),
            a
        )
    );
    assert_eq!(
        lines[1],
        format!(
            "{}  {}",
            hex(&official(&ccb3::Mode::Hash, &pattern(2048), 32)),
            b
        )
    );
    // exactly two spaces between digest and name
    assert!(lines[0].contains(&format!("  {a}")));
}

#[test]
fn stdin_and_dash_are_equivalent() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "input_2049.bin", &pattern(2049));
    let data = pattern(2049);
    let expect = hex(&official(&ccb3::Mode::Hash, &data, 32));

    let piped = run(&[], Some(&data));
    assert_eq!(piped.text(), format!("{expect}  -\n"));

    let dash = run(&["-"], Some(&data));
    assert_eq!(dash.text(), format!("{expect}  -\n"));

    let no_names = run(&["--no-names", &path], None);
    assert_eq!(no_names.text(), format!("{expect}\n"));

    let from_file = run(&["--no-names", &path], None);
    assert_eq!(
        piped.digest_line().split(' ').next(),
        from_file.digest_line().split(' ').next()
    );
}

#[test]
fn no_names_with_several_files() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_file(dir.path(), "a.bin", &pattern(1));
    let b = write_file(dir.path(), "b.bin", &pattern(2000));
    let r = run(&["--no-names", &a, &b], None);
    assert_eq!(r.text().lines().count(), 2);
    for line in r.text().lines() {
        assert_eq!(line.len(), 64);
        assert!(!line.contains(' '));
    }
}

#[test]
fn help_and_version() {
    let h = run(&["--help"], None);
    assert!(h.ok());
    assert!(h.text().contains("--derive-key"));
    assert!(h.text().contains("--check"));
    let v = run(&["--version"], None);
    assert!(v.ok());
    assert!(v.text().starts_with("ccb3sum "));
}

#[test]
fn unknown_flag_is_a_usage_error() {
    let r = run(&["--bogus"], None);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("unrecognized option"));
}
