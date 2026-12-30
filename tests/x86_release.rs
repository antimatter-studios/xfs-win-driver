//! Windows x86 (i686) releases (#90).
//!
//! WinFsp ships x86 binaries, Rust has `i686-pc-windows-gnullvm`, and
//! LLVM-MinGW publishes a UCRT i686 archive. These checks read the files
//! as text and need no Windows: the release workflow builds x86, the
//! installer accepts and rejects the PE machine, the x86 package uses
//! `ProgramFilesFolder`, the installed matrix and verify scripts know
//! `Program Files (x86)`, winget carries x86, and the docs and changelog
//! fragment say so.

use std::fs;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
        .replace("\r\n", "\n")
}

fn exists(rel: &str) -> bool {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel).exists()
}

/// The text of the job `name` in a workflow: from its key to the next
/// job key at the same indent.
fn job<'a>(workflow: &'a str, name: &str) -> &'a str {
    let start = workflow
        .find(&format!("\n  {name}:\n"))
        .unwrap_or_else(|| panic!("no job {name}"))
        + 1;
    let rest = &workflow[start + 1..];
    let end = rest
        .match_indices("\n  ")
        .find(|(i, _)| {
            let line = &rest[i + 1..];
            let first = line.chars().nth(2);
            first.is_some_and(|c| c.is_ascii_alphanumeric())
                && line[2..]
                    .split('\n')
                    .next()
                    .is_some_and(|l| l.trim_end().ends_with(':'))
        })
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    &workflow[start..start + 1 + end]
}

#[test]
fn the_release_builds_x86_with_the_newest_llvm_mingw_at_run_time() {
    let release = read(".github/workflows/release.yml");
    let build = job(&release, "build");
    assert!(
        build.contains("- arch: x86") || build.contains("arch: x86"),
        "release.yml has no x86 build matrix entry"
    );
    let x86 = build
        .split("- arch: ")
        .find(|entry| entry.starts_with("x86\n"))
        .expect("release.yml's matrix has no x86 entry");
    assert!(
        x86.contains("runner: windows-latest"),
        "the x86 leg must run on windows-latest:\n{x86}"
    );
    assert!(
        x86.contains("rust_target: i686-pc-windows-gnullvm"),
        "the x86 leg does not target i686-pc-windows-gnullvm:\n{x86}"
    );
    assert!(
        x86.contains("llvm_arch: i686"),
        "the x86 leg does not resolve the i686 LLVM-MinGW archive:\n{x86}"
    );
    assert!(
        release.contains("scripts/newest-key.sh llvm ${{ matrix.llvm_arch }}")
            && release.contains("scripts/fetch-llvm.sh ${{ matrix.llvm_arch }}"),
        "release.yml does not resolve and fetch the newest LLVM-MinGW through the scripts"
    );
    assert!(
        !release.contains("LLVM_MINGW_VER: 20260421"),
        "release.yml still pins LLVM-MinGW to 20260421 instead of resolving the newest at run time"
    );
    let newest = read("scripts/newest-release.sh");
    assert!(
        newest.contains("\"llvm-mingw i686\"") && newest.contains("ucrt-$2"),
        "newest-release.sh cannot resolve the newest LLVM-MinGW ucrt-i686 archive"
    );
    let fetch = read("scripts/fetch-llvm.sh");
    assert!(
        fetch.contains("x86_64 | aarch64 | i686"),
        "fetch-llvm.sh does not accept the i686 architecture"
    );
    let keys = read("scripts/newest-key.sh");
    assert!(
        keys.contains("x86_64|aarch64|i686"),
        "newest-key.sh does not accept the i686 architecture"
    );
    let fetch_newest = read("scripts/fetch-newest.sh");
    assert!(
        fetch_newest.contains("GITHUB_STEP_SUMMARY"),
        "the fetched LLVM-MinGW version is not recorded in the job summary"
    );
    let keeper = read(".github/workflows/keep-downloads.yml");
    assert!(
        keeper.contains("i686"),
        "keep-downloads.yml does not keep the x86 LLVM files for release runs"
    );
    let patch = build
        .split("\n      - name: ")
        .find(|step| step.starts_with("patch fsctl.h"))
        .expect("release.yml has no fsctl.h patch step");
    assert!(
        !patch.contains("matrix.arch == 'x64'") || patch.contains("x86"),
        "the fsctl.h patch still runs only for x64, not x86:\n{patch}"
    );
}

#[test]
fn the_installer_accepts_x86_and_rejects_a_mismatched_pe_machine() {
    let build = read("installer/build.ps1");
    assert!(
        build.contains("ValidateSet('x64','arm64','x86')")
            || build.contains("ValidateSet('x64', 'arm64', 'x86')"),
        "build.ps1's -Arch ValidateSet does not accept x86"
    );
    assert!(
        build.contains("0x14C") && build.contains("'x86'"),
        "build.ps1 does not map PE Machine 0x14C to x86"
    );
    assert!(
        !build.contains("Write-Warning \"ExePath PE Machine"),
        "build.ps1 only warns on a mismatched PE machine; it must reject it"
    );

    let product = read("installer/Product.wxs");
    assert!(
        product.contains("ProgramFilesFolder"),
        "Product.wxs never uses ProgramFilesFolder, which an x86 package needs"
    );
    assert!(
        product.contains("$(var.ProgramFilesFolder)"),
        "Product.wxs hardcodes ProgramFiles64Folder instead of selecting by architecture"
    );
    assert!(
        build.contains("ProgramFilesFolder"),
        "build.ps1 does not pass the architecture's Program Files folder to WiX"
    );
}

#[test]
fn a_mismatched_pe_machine_is_refused_after_the_sniff_catch() {
    let build = read("installer/build.ps1");
    let sniff = build
        .split("# PE-sniff $ExePath")
        .nth(1)
        .expect("build.ps1 has no PE-header sniff")
        .split("# Pull version out")
        .next()
        .expect("the PE-header sniff has no end");
    let catch = sniff
        .find("} catch {")
        .expect("the PE-header sniff does not catch a read error");
    let refuse = sniff
        .find("throw \"ExePath PE Machine")
        .expect("build.ps1 does not throw on a mismatched PE machine");
    assert!(
        refuse > catch,
        "the PE machine mismatch is thrown inside the try and its catch turns it into a warning:\n{sniff}"
    );
}

#[test]
fn the_verify_scripts_know_where_x86_installs() {
    for script in [
        "installer/verify-silent.ps1",
        "installer/verify-uninstall.ps1",
    ] {
        let text = read(script);
        assert!(
            text.contains("ProgramFiles(x86)"),
            "{script} does not know Program Files (x86)"
        );
        assert!(
            text.contains("x86"),
            "{script} does not handle an x86 installer"
        );
    }
}

#[test]
fn the_installed_matrix_runs_an_x86_leg() {
    let matrix = read(".github/workflows/matrix.yml");
    assert!(
        matrix.contains("ProgramFiles(x86)"),
        "matrix.yml does not look for the x86 installed driver under Program Files (x86)"
    );
    assert!(
        matrix.contains("x86") && matrix.contains("inputs.arch"),
        "matrix.yml is not parameterised by architecture"
    );

    let release = read(".github/workflows/release.yml");
    let installed = job(&release, "installed-matrix");
    assert!(
        installed.contains("xfs-win-driver-${{ matrix.arch }}")
            && installed.contains("arch: ${{ matrix.arch }}")
            && installed.contains("x86"),
        "release.yml's installed-matrix does not run an x86 leg through matrix.yml:\n{installed}"
    );
}

#[test]
fn winget_and_its_submission_cover_x86() {
    let installer = read("winget/installer.yaml");
    assert!(
        installer.contains("Architecture: x86"),
        "winget/installer.yaml has no Architecture: x86 entry"
    );
    assert!(
        installer.contains("xfs-win-driver-0.1.0-x86-Setup.exe")
            || installer.contains("-x86-Setup.exe"),
        "winget/installer.yaml has no x86 installer URL"
    );
    let submit = read("scripts/submit-winget.sh");
    assert!(
        submit.contains("xfs-win-driver-$version-x86-Setup.exe|x86"),
        "scripts/submit-winget.sh does not submit the x86 Setup.exe"
    );
}

#[test]
fn the_docs_and_a_changelog_fragment_cover_x86() {
    let readme = read("README.md");
    assert!(
        readme.contains("x64, x86 + arm64") || readme.contains("x64 + x86 + arm64"),
        "README.md does not list x86 beside x64 and arm64"
    );
    assert!(
        readme.contains("`arch` is `x64`, `x86` or `arm64`"),
        "README.md's install instructions do not name x86"
    );

    let installer = read("installer/README.md");
    assert!(
        installer.contains("x86") && installer.contains("0x14C"),
        "installer/README.md does not document x86 and PE Machine 0x14C"
    );
    assert!(
        installer.contains("Program Files (x86)") || installer.contains("ProgramFiles(x86)"),
        "installer/README.md does not document the x86 install path"
    );

    // Before a release the change is a fragment; a release gathers it into
    // CHANGELOG.md and deletes the fragment, so the released section carries
    // the entry instead.
    let fragment = "changelog.d/ci-90-windows-x86-installers.md";
    if exists(fragment) {
        let text = read(fragment);
        assert!(
            text.contains("x86") && text.contains("- "),
            "the changelog fragment does not describe the x86 change"
        );
    } else {
        let changelog = read("CHANGELOG.md");
        assert!(
            changelog.contains("Windows x86 (i686) installers"),
            "neither the changelog fragment at {fragment} nor CHANGELOG.md describes the x86 change"
        );
    }
}
