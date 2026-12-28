use super::{
    foreign_explicit_trustees, parse_icacls_output, parse_whoami_csv, sanitize_sid_tag,
    validate_owner_only_writable_aces, validate_private_aces,
};

fn check_windows_whoami_and_icacls_dacl_validation() {
    let id = parse_whoami_csv(
        "\"DESKTOP-BUILD\\alice\",\"S-1-5-21-111111111-222222222-333333333-1001\"\r\n",
    )
    .unwrap();
    assert_eq!(id.account_name, "DESKTOP-BUILD\\alice");
    assert_eq!(
        sanitize_sid_tag(&id.user_sid),
        "s-1-5-21-111111111-222222222-333333333-1001"
    );

    let protected = concat!(
        "C:\\Temp\\crab-cap-1 NT AUTHORITY\\SYSTEM:(OI)(CI)(F)\r\n",
        "                    DESKTOP-BUILD\\alice:(OI)(CI)(F)\r\n",
        "\r\n",
        "Successfully processed 1 files; Failed processing 0 files\r\n",
    );
    let aces = parse_icacls_output(protected, "C:\\Temp\\crab-cap-1").unwrap();
    assert!(validate_private_aces(&aces, &id));
    assert!(validate_owner_only_writable_aces(&aces, &id));

    let inherited = concat!(
        "C:\\Temp\\crab-cap-1 DESKTOP-BUILD\\alice:(I)(OI)(CI)(F)\r\n",
        "                    BUILTIN\\Users:(I)(OI)(CI)(M)\r\n",
        "\r\n",
    );
    let inherited_aces = parse_icacls_output(inherited, "C:\\Temp\\crab-cap-1").unwrap();
    assert!(!validate_private_aces(&inherited_aces, &id));
    assert!(!validate_owner_only_writable_aces(&inherited_aces, &id));

    let explicit_peer = concat!(
        "C:\\Temp\\crab-cap-1 DESKTOP-BUILD\\alice:(OI)(CI)(F)\r\n",
        "                    DESKTOP-BUILD\\bob:(OI)(CI)(RX)\r\n",
        "\r\n",
    );
    let peer_aces = parse_icacls_output(explicit_peer, "C:\\Temp\\crab-cap-1").unwrap();
    assert!(!validate_private_aces(&peer_aces, &id));
    assert!(validate_owner_only_writable_aces(&peer_aces, &id));
    assert_eq!(
        foreign_explicit_trustees(&peer_aces, &id),
        vec![String::from("DESKTOP-BUILD\\bob")]
    );
}

#[test]
fn windows_whoami_and_icacls_dacl_validation_enforces_protected_owner_only_access() {
    check_windows_whoami_and_icacls_dacl_validation();
}
