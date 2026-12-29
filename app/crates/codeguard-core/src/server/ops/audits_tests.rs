use super::*;

#[test]
fn only_plain_names_and_https_addresses_are_accepted() {
    for ok in ["example", "lending-pool", "https://github.com/a/b.git"] {
        assert!(is_source(ok), "{ok}");
    }
    for bad in [
        "",
        "../etc",
        ".git",
        "--upload-pack=x",
        "git@github.com:a/b",
        "http://a/b",
        "file:///etc",
        "https://user:key@host/a",
        "https://a b",
    ] {
        assert!(!is_source(bad), "{bad}");
    }
}

#[test]
fn targets_come_from_the_audit_folder() {
    let home = tempfile::tempdir().unwrap();
    for name in ["beta", "alpha", ".hidden"] {
        std::fs::create_dir_all(home.path().join("targets").join(name)).unwrap();
    }
    std::fs::write(home.path().join("current-target"), "beta\n").unwrap();
    let (current, targets) = read_targets(home.path());
    assert_eq!(current.as_deref(), Some("beta"));
    assert_eq!(targets, ["alpha", "beta"]);
}

#[test]
fn activity_pages_forward_and_leaves_a_half_written_line() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("activity.jsonl"),
        "{\"n\":1}\nnot json\n{\"n\":3}\n{\"n\":",
    )
    .unwrap();
    let first = read_activity(home.path(), 0);
    assert_eq!(first.entries.len(), 2);
    assert_eq!((first.next, first.more), (3, false));
    assert!(read_activity(home.path(), first.next).entries.is_empty());
}
