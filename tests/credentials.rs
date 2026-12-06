#[test]
fn credentials_parse() {
    use venue_deribit::Credentials;
    let c = Credentials::parse("# testnet\nclient_id  abc\nclient_secret s3 cr\n").expect("parses");
    assert_eq!(c.client_id, "abc");
    assert_eq!(format!("{:?}", c.secret), "Secret(<secret>)");
    for (text, err) in [
        ("client_id a\n", "missing client_secret"),
        ("client_secret s\n", "missing client_id"),
        (
            "client_id a\nclient_id b\nclient_secret s\n",
            "line 2: client_id given twice",
        ),
        ("api_key a\n", "line 1: unknown key api_key"),
        ("client_id\n", "line 1: expected \"<key> <value>\""),
    ] {
        assert_eq!(Credentials::parse(text).expect_err(text), err);
    }
}

#[test]
fn credentials_file_mode() {
    use std::os::unix::fs::PermissionsExt;
    use venue_deribit::Credentials;
    let dir = std::env::temp_dir().join(format!("venue_deribit_creds_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod dir");
    let f = dir.join("testnet");
    std::fs::write(&f, "client_id a\nclient_secret s\n").expect("write");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let e = Credentials::load(&f).expect_err("world readable");
    assert!(e.ends_with("readable by others, chmod 600"), "{e}");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    assert_eq!(Credentials::load(&f).expect("loads").client_id, "a");
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
