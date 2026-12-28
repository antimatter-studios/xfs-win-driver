//! Guards for the medium-severity audit findings: partition geometry,
//! per-entry ownership, and launcher command-line quoting.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn open_partition_body() -> String {
    let src = read("src/mount.rs");
    let at = src
        .find("pub fn open_partition(")
        .expect("src/mount.rs has no open_partition");
    let rest = &src[at..];
    let end = rest.find("\n    /// Configure the dismount policy").unwrap_or(rest.len());
    rest[..end].to_string()
}

#[test]
fn partition_geometry_uses_the_partitions_logical_sector_size_with_checked_math() {
    let body = open_partition_body();
    assert!(
        !body.contains("* 512"),
        "open_partition still hard-codes 512-byte sectors:\n{body}"
    );
    assert!(
        body.contains("p.sector_size"),
        "open_partition does not read Partition.sector_size:\n{body}"
    );
    let checked = body.matches("checked_mul").count();
    assert!(
        checked >= 2,
        "open_partition must checked_mul both base and length, found {checked}:\n{body}"
    );
    assert!(
        body.contains("checked_add") && body.contains("src.size()"),
        "open_partition does not reject a slice that ends past the device:\n{body}"
    );
}

#[test]
fn mounted_entries_derive_security_from_the_inode_not_one_volume_descriptor() {
    let src = read("src/mount.rs");
    let at = src
        .find("fn get_security_by_name")
        .expect("no get_security_by_name");
    let rest = &src[at..];
    let end = rest.find("fn open(").expect("no open callback");
    let body = &rest[..end];
    assert!(
        body.contains("entry_security_sddl"),
        "get_security_by_name still returns the volume descriptor for every entry:\n{body}"
    );
    assert!(
        body.contains("system.posix_acl_access"),
        "get_security_by_name does not consult the XFS access ACL:\n{body}"
    );
    assert!(
        !body.contains("VOLUME_SECURITY_SDDL") && !body.contains("volume_security_descriptor()"),
        "get_security_by_name still uses the volume-wide descriptor:\n{body}"
    );
}

fn command_line_value(wxs: &str) -> String {
    let at = wxs
        .find("Name=\"CommandLine\"")
        .expect("Product.wxs has no CommandLine value");
    let rest = &wxs[at..];
    let start = rest.find("Value=\"").expect("no Value") + "Value=\"".len();
    let end = rest[start..].find('"').expect("unterminated Value") + start;
    rest[start..end].to_string()
}

#[test]
fn the_launcher_command_line_quotes_its_substituted_arguments() {
    let wxs = read("installer/Product.wxs");
    let value = command_line_value(&wxs);
    assert!(
        value.contains("&quot;%2&quot;"),
        "the device path %2 is not quoted: {value}"
    );
    assert!(
        value.contains("&quot;%1&quot;"),
        "the drive argument %1 is not quoted: {value}"
    );
    assert!(
        value.contains("--part &quot;%3&quot;") || value.contains("--part %3"),
        "the partition argument is malformed: {value}"
    );
}

#[test]
fn a_quote_in_the_disk_argument_is_refused_before_the_volume_is_opened() {
    let out = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .arg("mount")
        .arg("C:\\evil\" --scratch-sidecar C:\\sidecar.json")
        .args(["--drive", "X:"])
        .output()
        .expect("run xfs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "a quote in the disk path was accepted: {stderr}");
    assert!(
        stderr.contains("launcher") || stderr.contains("quote"),
        "the refusal does not name the launcher quoting rule: {stderr}"
    );
    assert!(
        !stderr.contains("opening XFS on"),
        "the argument was not checked before opening the disk: {stderr}"
    );
}

#[test]
fn an_ordinary_path_with_spaces_still_reaches_the_volume_open() {
    let out = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .arg("mount")
        .arg("C:\\path with spaces\\disk image.img")
        .args(["--drive", "X:"])
        .output()
        .expect("run xfs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("opening XFS on"),
        "spaces in an ordinary path were rejected before opening: {stderr}"
    );
}

#[test]
fn powershell_is_invoked_by_full_system_path_and_without_a_profile() {
    let wxs = read("installer/Product.wxs");
    let ps = read("installer/Product.wxs");
    assert!(
        !wxs.contains("Value=\"powershell.exe") && !wxs.contains("Target=\"powershell.exe\""),
        "Product.wxs still invokes bare powershell.exe"
    );
    assert!(
        ps.contains("WindowsPowerShell\\v1.0\\powershell.exe"),
        "Product.wxs does not use the full PowerShell system path"
    );
    for line in wxs.lines().filter(|l| l.contains("Mount-Xfs.ps1")) {
        assert!(
            line.contains("-NoProfile"),
            "a PowerShell invocation omits -NoProfile: {line}"
        );
    }
}

#[test]
fn an_empty_winfsp_sha_fails_the_bundle_unless_dev_bypass_is_requested() {
    let ps = read("installer/build.ps1");
    let at = ps
        .find("if ($WinFspSha256)")
        .expect("build.ps1 has no WinFsp SHA check");
    let tail = &ps[at..at + ps[at..].len().min(1200)];
    assert!(
        tail.contains("throw") || tail.contains("exit 1"),
        "an empty WinFspSha256 only warns instead of failing:\n{tail}"
    );
    assert!(
        ps.contains("AllowUnverifiedWinFsp") || ps.contains("SkipWinFspHashCheck"),
        "build.ps1 provides no explicit development bypass for an empty SHA"
    );
}
