//! Per-entry Windows security descriptors derived from XFS ownership bits.

use xfs_win_driver::mount::entry_security_sddl;

fn grants_builtin_users(sddl: &str) -> bool {
    sddl.contains(";;;BU)")
}

fn builtin_users_rights(sddl: &str) -> Vec<String> {
    sddl.split("(A;;")
        .filter_map(|ace| ace.strip_suffix(";;;BU)"))
        .map(str::to_string)
        .collect()
}

#[test]
fn an_owner_only_file_is_not_readable_by_builtin_users() {
    let sddl = entry_security_sddl(0o100600, None);
    assert!(sddl.contains(";;;SY)"), "SYSTEM must keep full control: {sddl}");
    assert!(sddl.contains(";;;BA)"), "Administrators must keep full control: {sddl}");
    assert!(
        !grants_builtin_users(&sddl),
        "a 0600 file still grants access to Builtin Users: {sddl}"
    );
}

#[test]
fn an_owner_only_directory_is_not_listable_by_builtin_users() {
    let sddl = entry_security_sddl(0o040700, None);
    assert!(
        !grants_builtin_users(&sddl),
        "a 0700 directory still grants access to Builtin Users: {sddl}"
    );
}

#[test]
fn a_world_readable_file_grants_read_but_not_write_to_builtin_users() {
    let sddl = entry_security_sddl(0o100644, None);
    let rights = builtin_users_rights(&sddl);
    assert!(
        rights.iter().any(|r| r.contains("FR")),
        "a 0644 file is not readable by Builtin Users: {sddl}"
    );
    for r in &rights {
        for write in ["FA", "FW", "GA", "GW"] {
            assert!(!r.contains(write), "a 0644 file grants users write ({write}): {sddl}");
        }
    }
}

#[test]
fn the_access_acl_other_entry_restricts_world_access() {
    // VFS posix_acl_xattr: version 2 (LE), then entries of tag/perm/id.
    let mut acl = Vec::new();
    acl.extend_from_slice(&2u32.to_le_bytes());
    // OTHER with no permissions, even though mode says 0644.
    acl.extend_from_slice(&0x20u16.to_le_bytes());
    acl.extend_from_slice(&0u16.to_le_bytes());
    acl.extend_from_slice(&u32::MAX.to_le_bytes());
    let sddl = entry_security_sddl(0o100644, Some(&acl));
    assert!(
        !grants_builtin_users(&sddl),
        "an ACL OTHER::--- entry still let Builtin Users in: {sddl}"
    );
}

#[test]
fn a_malformed_acl_fails_closed() {
    let sddl = entry_security_sddl(0o100644, Some(b"not-an-acl"));
    assert!(
        !grants_builtin_users(&sddl),
        "a malformed ACL fell back to granting world access: {sddl}"
    );
}
