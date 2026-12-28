//! Configurable POSIX UID/GID to Windows SID mapping for per-entry security.
//!
//! The default (no mapping configured) stays fail-closed: every local user is
//! treated as POSIX "other". Once a mapping is configured, owner, group and
//! named-user/named-group ACL entries become allow ACEs for the mapped SID.

use std::process::Command;

use xfs_win_driver::mount::{
    entry_security_sddl, entry_security_sddl_with_mapping, PosixIdMap, PosixOwner,
};

const USER_UID: u32 = 1000;
const GROUP_GID: u32 = 2000;
const USER_SID: &str = "S-1-5-21-111-222-333-1001";
const GROUP_SID: &str = "S-1-5-21-111-222-333-2001";
const NAMED_USER_UID: u32 = 2000;
const NAMED_USER_SID: &str = "S-1-5-21-111-222-333-2002";
const NAMED_GROUP_GID: u32 = 3000;
const NAMED_GROUP_SID: &str = "S-1-5-21-111-222-333-3001";
const UNMAPPED_GID: u32 = 4000;
const UNMAPPED_SID: &str = "S-1-5-21-111-222-333-4001";

const ACL_USER_OBJ: u16 = 0x01;
const ACL_USER: u16 = 0x02;
const ACL_GROUP_OBJ: u16 = 0x04;
const ACL_GROUP: u16 = 0x08;
const ACL_MASK: u16 = 0x10;
const ACL_OTHER: u16 = 0x20;
const ACL_UNDEFINED_ID: u32 = u32::MAX;

/// Build a VFS `system.posix_acl_access` xattr value (version 2).
fn posix_acl(entries: &[(u16, u16, u32)]) -> Vec<u8> {
    let mut acl = Vec::new();
    acl.extend_from_slice(&2u32.to_le_bytes());
    for &(tag, perm, id) in entries {
        acl.extend_from_slice(&tag.to_le_bytes());
        acl.extend_from_slice(&perm.to_le_bytes());
        acl.extend_from_slice(&id.to_le_bytes());
    }
    acl
}

/// The rights string of the allow ACE for `sid`, if the descriptor has one.
fn rights_for(sddl: &str, sid: &str) -> Option<String> {
    let suffix = format!(";;;{sid})");
    sddl.split("(A;;")
        .filter_map(|ace| ace.strip_suffix(&suffix))
        .map(str::to_string)
        .reduce(|mut a, b| {
            a.push_str(&b);
            a
        })
}

fn assert_system_and_administrators_keep_full_control(sddl: &str) {
    assert!(
        sddl.starts_with("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)"),
        "SYSTEM and Administrators must keep full control: {sddl}"
    );
}

fn has_builtin_users(sddl: &str) -> bool {
    sddl.contains(";;;BU)")
}

fn uid_map_with_owner() -> PosixIdMap {
    let mut m = PosixIdMap::default();
    m.insert_uid(USER_UID, USER_SID).unwrap();
    m.insert_gid(GROUP_GID, GROUP_SID).unwrap();
    m
}

#[test]
fn an_owner_only_file_grants_the_mapped_owner_read_and_write() {
    let sddl = entry_security_sddl_with_mapping(
        0o100600,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &uid_map_with_owner(),
    );
    assert_system_and_administrators_keep_full_control(&sddl);
    assert_eq!(rights_for(&sddl, USER_SID).as_deref(), Some("FRFW"), "{sddl}");
    assert!(
        !has_builtin_users(&sddl),
        "a 0600 file must still not grant Builtin Users: {sddl}"
    );
}

#[test]
fn an_owner_only_directory_grants_the_mapped_owner_read_write_and_traverse() {
    let sddl = entry_security_sddl_with_mapping(
        0o040700,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &uid_map_with_owner(),
    );
    assert_system_and_administrators_keep_full_control(&sddl);
    assert_eq!(
        rights_for(&sddl, USER_SID).as_deref(),
        Some("FRFWFX"),
        "{sddl}"
    );
    assert!(!has_builtin_users(&sddl), "{sddl}");
}

#[test]
fn a_group_only_file_grants_the_mapped_group_without_granting_others() {
    let sddl = entry_security_sddl_with_mapping(
        0o100640,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &uid_map_with_owner(),
    );
    assert_system_and_administrators_keep_full_control(&sddl);
    // The owner SID gets rw, the group SID gets r, and "other" (0) gets no
    // Builtin Users ACE.
    assert_eq!(rights_for(&sddl, USER_SID).as_deref(), Some("FRFW"), "{sddl}");
    assert_eq!(rights_for(&sddl, GROUP_SID).as_deref(), Some("FR"), "{sddl}");
    assert!(!has_builtin_users(&sddl), "{sddl}");
}

#[test]
fn a_group_only_mode_with_only_the_gid_mapped_grants_just_the_group() {
    let mut map = PosixIdMap::default();
    map.insert_gid(GROUP_GID, GROUP_SID).unwrap();
    let sddl = entry_security_sddl_with_mapping(
        0o100640,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &map,
    );
    assert_eq!(rights_for(&sddl, GROUP_SID).as_deref(), Some("FR"), "{sddl}");
    assert_eq!(rights_for(&sddl, USER_SID), None, "{sddl}");
    assert!(!has_builtin_users(&sddl), "{sddl}");
}

#[test]
fn named_user_and_named_group_acl_entries_are_mapped_and_masked() {
    let acl = posix_acl(&[
        (ACL_USER_OBJ, 0o6, ACL_UNDEFINED_ID),
        (ACL_USER, 0o7, NAMED_USER_UID),
        (ACL_GROUP_OBJ, 0o0, ACL_UNDEFINED_ID),
        (ACL_GROUP, 0o6, NAMED_GROUP_GID),
        (ACL_GROUP, 0o7, UNMAPPED_GID),
        (ACL_MASK, 0o5, ACL_UNDEFINED_ID),
        (ACL_OTHER, 0o0, ACL_UNDEFINED_ID),
    ]);
    let mut map = PosixIdMap::default();
    map.insert_uid(NAMED_USER_UID, NAMED_USER_SID).unwrap();
    map.insert_gid(NAMED_GROUP_GID, NAMED_GROUP_SID).unwrap();
    let sddl = entry_security_sddl_with_mapping(
        0o100600,
        Some(&acl),
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &map,
    );
    assert_system_and_administrators_keep_full_control(&sddl);
    // Named user rwx masked by r-x = r-x.
    assert_eq!(
        rights_for(&sddl, NAMED_USER_SID).as_deref(),
        Some("FRFX"),
        "{sddl}"
    );
    // Named group rw masked by r-x = r.
    assert_eq!(
        rights_for(&sddl, NAMED_GROUP_SID).as_deref(),
        Some("FR"),
        "{sddl}"
    );
    // Unmapped owner/group/named entries are omitted, fail-closed.
    assert_eq!(rights_for(&sddl, USER_SID), None, "{sddl}");
    assert_eq!(rights_for(&sddl, GROUP_SID), None, "{sddl}");
    assert_eq!(rights_for(&sddl, UNMAPPED_SID), None, "{sddl}");
    assert!(!has_builtin_users(&sddl), "{sddl}");
}

#[test]
fn the_acl_mask_limits_owner_named_entries_but_not_other() {
    let acl = posix_acl(&[
        (ACL_USER_OBJ, 0o6, ACL_UNDEFINED_ID),
        (ACL_USER, 0o7, NAMED_USER_UID),
        (ACL_GROUP_OBJ, 0o0, ACL_UNDEFINED_ID),
        (ACL_MASK, 0o4, ACL_UNDEFINED_ID),
        (ACL_OTHER, 0o4, ACL_UNDEFINED_ID),
    ]);
    let mut map = PosixIdMap::default();
    map.insert_uid(NAMED_USER_UID, NAMED_USER_SID).unwrap();
    let sddl = entry_security_sddl_with_mapping(
        0o100600,
        Some(&acl),
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &map,
    );
    assert_eq!(
        rights_for(&sddl, NAMED_USER_SID).as_deref(),
        Some("FR"),
        "mask r-- must limit named user rwx to read: {sddl}"
    );
    // Other is not masked: read still reaches Builtin Users.
    assert!(has_builtin_users(&sddl), "{sddl}");
}

#[test]
fn wsl_style_mapping_maps_unconfigured_ids_to_s_1_22() {
    let map = PosixIdMap::default().with_wsl_fallback();
    let sddl = entry_security_sddl_with_mapping(
        0o100600,
        None,
        Some(PosixOwner {
            uid: 1000,
            gid: 2000,
        }),
        &map,
    );
    assert_eq!(
        rights_for(&sddl, "S-1-22-1-1000").as_deref(),
        Some("FRFW"),
        "{sddl}"
    );
    assert_eq!(rights_for(&sddl, "S-1-22-2-2000"), None, "{sddl}");
    assert!(!has_builtin_users(&sddl), "{sddl}");

    let group_only = entry_security_sddl_with_mapping(
        0o100640,
        None,
        Some(PosixOwner {
            uid: 1000,
            gid: 2000,
        }),
        &map,
    );
    assert_eq!(
        rights_for(&group_only, "S-1-22-2-2000").as_deref(),
        Some("FR"),
        "{group_only}"
    );
}

#[test]
fn explicit_table_entries_override_wsl_fallback() {
    let mut map = PosixIdMap::default();
    map.insert_uid(USER_UID, USER_SID).unwrap();
    let map = map.with_wsl_fallback();
    let sddl = entry_security_sddl_with_mapping(
        0o100600,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &map,
    );
    assert_eq!(rights_for(&sddl, USER_SID).as_deref(), Some("FRFW"), "{sddl}");
    assert_eq!(rights_for(&sddl, "S-1-22-1-1000"), None, "{sddl}");
}

#[test]
fn the_default_mapping_is_unchanged_and_fail_closed() {
    let empty = PosixIdMap::default();
    assert!(empty.is_empty());
    for (mode, acl) in [
        (0o100600u16, None),
        (0o100644u16, None),
        (0o040700u16, None),
        (0o040755u16, None),
    ] {
        let expected = entry_security_sddl(mode, acl);
        let mapped = entry_security_sddl_with_mapping(
            mode,
            acl,
            Some(PosixOwner {
                uid: USER_UID,
                gid: GROUP_GID,
            }),
            &empty,
        );
        assert_eq!(
            mapped, expected,
            "the default mapping changed a mode {mode:o} descriptor"
        );
        assert_eq!(mapped, entry_security_sddl(mode, acl));
    }
    let owner_only = entry_security_sddl_with_mapping(
        0o100600,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &empty,
    );
    assert_system_and_administrators_keep_full_control(&owner_only);
    assert!(!has_builtin_users(&owner_only), "{owner_only}");
    assert_eq!(owner_only.split("(A;;").count(), 3, "{owner_only}");
}

#[test]
fn unmapped_ids_grant_nothing_and_do_not_fall_back_to_everyone() {
    let mut map = PosixIdMap::default();
    map.insert_uid(NAMED_USER_UID, NAMED_USER_SID).unwrap();
    let sddl = entry_security_sddl_with_mapping(
        0o100640,
        None,
        Some(PosixOwner {
            uid: USER_UID,
            gid: UNMAPPED_GID,
        }),
        &map,
    );
    assert_eq!(rights_for(&sddl, USER_SID), None, "{sddl}");
    assert_eq!(rights_for(&sddl, GROUP_SID), None, "{sddl}");
    assert_eq!(rights_for(&sddl, NAMED_USER_SID), None, "{sddl}");
    assert!(!has_builtin_users(&sddl), "{sddl}");
    assert_system_and_administrators_keep_full_control(&sddl);
}

#[test]
fn a_malformed_acl_stays_fail_closed_even_with_a_mapping() {
    let sddl = entry_security_sddl_with_mapping(
        0o100660,
        Some(b"not-an-acl"),
        Some(PosixOwner {
            uid: USER_UID,
            gid: GROUP_GID,
        }),
        &uid_map_with_owner(),
    );
    assert_system_and_administrators_keep_full_control(&sddl);
    assert_eq!(rights_for(&sddl, USER_SID), None, "{sddl}");
    assert_eq!(rights_for(&sddl, GROUP_SID), None, "{sddl}");
    assert!(!has_builtin_users(&sddl), "{sddl}");
}

#[test]
fn mapping_specs_parse_and_validate_sids() {
    assert_eq!(
        PosixIdMap::parse_uid_mapping("1000=S-1-5-21-111-222-333-1001").unwrap(),
        (1000, USER_SID.to_string())
    );
    assert_eq!(
        PosixIdMap::parse_gid_mapping("2000=S-1-22-2-2000").unwrap(),
        (2000, "S-1-22-2-2000".to_string())
    );

    let no_equals = PosixIdMap::parse_uid_mapping(USER_SID).unwrap_err().to_string();
    assert!(
        no_equals.contains("UID=SID"),
        "error does not name the expected form: {no_equals}"
    );

    let bad_uid = PosixIdMap::parse_uid_mapping("abc=S-1-5-21-1").unwrap_err().to_string();
    assert!(bad_uid.contains("uid") || bad_uid.contains("UID"), "{bad_uid}");

    let bad_sid = PosixIdMap::parse_uid_mapping("1000=not-a-sid").unwrap_err().to_string();
    assert!(bad_sid.contains("SID"), "{bad_sid}");

    let injected = PosixIdMap::parse_uid_mapping("1000=S-1-5-21-1)(A;;FA;;;WD").unwrap_err().to_string();
    assert!(injected.contains("SID"), "{injected}");

    let bad_gid_form = PosixIdMap::parse_gid_mapping("nonsense").unwrap_err().to_string();
    assert!(
        bad_gid_form.contains("GID=SID"),
        "error does not name the expected form: {bad_gid_form}"
    );

    let mut map = PosixIdMap::default();
    let insert_err = map.insert_uid(1000, "S-1-5-21-x").unwrap_err().to_string();
    assert!(insert_err.contains("SID"), "{insert_err}");
    map.insert_gid(2000, GROUP_SID).unwrap();
    assert_eq!(map.resolve_gid(2000).as_deref(), Some(GROUP_SID));
    assert_eq!(map.resolve_uid(1000), None);
}

#[test]
fn mount_help_lists_the_mapping_options_and_bad_specs_are_refused_early() {
    let help = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .args(["mount", "--help"])
        .output()
        .expect("run xfs mount --help");
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    for flag in ["--uid-map", "--gid-map", "--wsl-sid-map"] {
        assert!(help.contains(flag), "mount --help lacks {flag}: {help}");
    }

    let out = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .args([
            "mount",
            "does-not-exist.img",
            "--drive",
            "X:",
            "--uid-map",
            "bad",
        ])
        .output()
        .expect("run xfs mount");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "invalid --uid-map was accepted: {stderr}");
    assert!(
        stderr.contains("uid-map") || stderr.contains("UID=SID"),
        "error does not explain the invalid --uid-map spec: {stderr}"
    );
}
