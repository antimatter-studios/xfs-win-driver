//! The installed driver's privilege boundaries, checked as text.
//!
//! These are properties of the Windows-only surface (the MSI source and
//! the `cfg(windows)` adapter in `src/mount.rs`), so they run on every
//! host and need no WinFsp install.

use std::fs;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn launcher_security_dacl(wxs: &str) -> String {
    let idx = wxs
        .find("Name=\"Security\"")
        .expect("Product.wxs registers no launcher Security DACL");
    let rest = &wxs[idx..];
    let start = rest.find("Value=\"").expect("Security has no Value") + "Value=\"".len();
    let end = rest[start..]
        .find('"')
        .expect("unterminated Security Value")
        + start;
    rest[start..end].to_string()
}

#[test]
fn the_launcher_service_class_is_not_controllable_by_every_user() {
    let wxs = read("installer/Product.wxs");
    let dacl = launcher_security_dacl(&wxs);
    assert!(
        !dacl.contains(";;;WD)"),
        "the xfs-mount launcher class grants start/stop/list to Everyone (WD): {dacl}"
    );
    assert!(
        dacl.contains(";;;BA)"),
        "the xfs-mount launcher class does not grant control to Administrators: {dacl}"
    );
    assert!(
        dacl.contains(";;;SY)"),
        "the xfs-mount launcher class does not grant control to SYSTEM: {dacl}"
    );
}

#[test]
fn winfsp_is_loaded_from_its_install_directory_before_init() {
    let src = read("src/mount.rs");
    let run_at = src
        .find("pub fn run(mount: Mount")
        .expect("mount adapter has no run entry point");
    let run = &src[run_at..];
    let preload_at = run
        .find("preload_winfsp")
        .expect("the mount adapter does not preload WinFsp before init");
    let init_at = run
        .find("winfsp::winfsp_init()")
        .expect("the mount adapter never initializes WinFsp");
    assert!(
        preload_at < init_at,
        "preload_winfsp must run before winfsp::winfsp_init()"
    );

    let preload_at = src
        .find("fn preload_winfsp")
        .expect("src/mount.rs has no preload_winfsp helper");
    let preload = &src[preload_at..];
    let next_fn = preload
        .find("\n    fn ")
        .or_else(|| preload.find("\nfn "))
        .unwrap_or(preload.len());
    let preload = &preload[..next_fn];
    assert!(
        preload.contains(r#"SOFTWARE\\WOW6432Node\\WinFsp"#),
        "preload_winfsp does not resolve WinFsp's InstallDir from WOW6432Node: {preload}"
    );
    assert!(
        preload.contains("LoadLibraryExW"),
        "preload_winfsp does not load the full path with LoadLibraryExW: {preload}"
    );
}

#[test]
fn files_and_directories_get_a_descriptor_that_limits_writes_to_administrators() {
    let src = read("src/mount.rs");
    let const_at = src
        .find("VOLUME_SECURITY_SDDL")
        .expect("src/mount.rs has no volume security descriptor constant");
    let rest = &src[const_at..];
    let q1 = rest.find('"').expect("no SDDL string") + 1;
    let q2 = rest[q1..].find('"').expect("unterminated SDDL string") + q1;
    let sddl = &rest[q1..q2];

    assert!(
        sddl.contains(";;;BA)") && sddl.contains(";;;SY)"),
        "the volume descriptor does not grant full control to Administrators and SYSTEM: {sddl}"
    );
    assert!(
        !sddl.contains(";;;WD)"),
        "the volume descriptor grants access to Everyone: {sddl}"
    );
    for write_rights in ["GA", "GW", "FA", "FW"] {
        assert!(
            !sddl.contains(&format!("{write_rights};;;BU)")),
            "the volume descriptor lets ordinary users write ({write_rights};;;BU): {sddl}"
        );
    }
    assert!(
        sddl.contains("GRGX;;;BU)"),
        "the volume descriptor does not give ordinary users read access: {sddl}"
    );

    let gsbn_at = src
        .find("fn get_security_by_name")
        .expect("no get_security_by_name callback");
    let gsbn = &src[gsbn_at..];
    let end = gsbn.find("fn open(").expect("no open callback after get_security_by_name");
    let gsbn = &gsbn[..end];
    assert!(
        !gsbn.contains("sz_security_descriptor: 0"),
        "get_security_by_name still returns an empty security descriptor"
    );
    assert!(
        gsbn.contains("sz_security_descriptor:"),
        "get_security_by_name does not report the descriptor size"
    );
    assert!(
        gsbn.contains("VOLUME_SECURITY_SDDL")
            || gsbn.contains("security_descriptor")
            || gsbn.contains("file_security"),
        "get_security_by_name does not install the volume security descriptor"
    );
}

#[test]
fn get_security_is_implemented_and_set_security_does_not_fake_success() {
    let src = read("src/mount.rs");
    assert!(
        src.contains("fn get_security("),
        "the adapter has no get_security callback"
    );
    let set_at = src
        .find("fn set_security(")
        .expect("no set_security callback");
    let rest = &src[set_at..];
    let end = rest.find("\n        fn ").expect("no callback after set_security");
    let body = &rest[..end];
    assert!(
        body.contains("STATUS_NOT_SUPPORTED") || body.contains("NOT_SUPPORTED"),
        "set_security still reports success without persisting: {body}"
    );
}

#[test]
fn every_winfsp_init_is_preceded_by_the_preload_guard() {
    let src = read("src/mount.rs");
    let mut from = 0;
    let mut calls = 0;
    while let Some(at) = src[from..].find("winfsp::winfsp_init()") {
        let at = from + at;
        calls += 1;
        let before = &src[..at];
        let fn_at = before.rfind("fn ").expect("init is inside a function");
        let line_end = before[fn_at..].find('{').expect("function body") + fn_at;
        let body = &src[fn_at..at];
        assert!(
            body.contains("preload_winfsp()"),
            "winfsp_init is reachable without preload_winfsp in its function"
        );
        let _ = line_end;
        from = at + 1;
    }
    assert!(calls > 0, "no WinFsp init call found");
}
