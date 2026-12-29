//! The WinFsp the installer bundles is the newest release (#56).
//!
//! It is resolved when a job runs, checked against the SHA-256 GitHub
//! publishes for it, recorded, and kept for when the release host is down. A
//! version written into this repository goes stale unnoticed, and a file that
//! cannot be checked must stop the job. These checks run the fetch scripts
//! with a stand-in release API and host, and read `build.ps1` and the
//! workflows as text; they need bash and jq, but no network and no Windows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FETCH: &str = "scripts/fetch-winfsp-msi.sh";
const KEY: &str = "scripts/newest-key.sh";
const BUILD: &str = "installer/build.ps1";
/// Where the MSI and its record are kept, which `actions/cache` must carry.
const KEPT: &str = "installer/redist";
const RECORD: &str = "installer/redist/winfsp.record";

/// What the stand-in release host sends for every file.
const PUBLISHED: &str = "the published bytes\n";
const SHA256: &str = "0b61bacf1b9e06b3c5239fc37519c10ba314e426c59a3f441ebd875cecd44baf";
const TAMPERED: &str = "the tampered bytes!\n";

/// Stand-ins, read through `BASH_ENV`. `gh api` answers from
/// `$API/<owner>-<repo>.json` through the caller's own filter, or fails when
/// `$API` is empty; `curl` sends `$SERVED`, or a 504 when it is empty.
const STAND_INS: &str = r#"gh() {
    local filter=. repo= arg
    [ "$1" = api ] || { echo "stand-in gh: $*" >&2; return 2; }
    [ -n "${API:-}" ] || { echo "gh: HTTP 503" >&2; return 1; }
    shift
    while [ $# -gt 0 ]; do
        case "$1" in
            --jq|-q) filter="$2"; shift ;;
            repos/*|/repos/*) arg="${1#/}"; repo="$(printf '%s' "$arg" | cut -d / -f 2,3 | tr / -)" ;;
        esac
        shift
    done
    jq -r "$filter" "$API/$repo.json"
}
curl() {
    local out=
    while [ $# -gt 0 ]; do
        if [ "$1" = -o ]; then out="$2"; shift; fi
        shift
    done
    if [ -z "${SERVED:-}" ]; then
        echo "curl: (22) The requested URL returned error: 504" >&2
        return 22
    fi
    printf '%s' "$SERVED" > "$out"
}
"#;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

/// WinFsp's releases, neither first nor last the newest: 99.10 is newer than
/// 99.9, and 99.11 is a beta. `digest` is as the API publishes it, or null.
fn publish(dir: &Path, newest: &str, digest: Option<&str>) {
    let digest = digest.map_or("null".to_string(), |d| format!("\"sha256:{d}\""));
    let release = |version: &str, pre: bool| {
        let assets: Vec<String> = ["winfsp-tests-V.zip", "winfsp-V.msi"]
            .iter()
            .map(|name| {
                let name = name.replace('V', version);
                format!(
                    r#"{{"name":"{name}","digest":{digest},"browser_download_url":"https://github.com/winfsp/winfsp/releases/download/v{version}/{name}"}}"#
                )
            })
            .collect();
        format!(
            r#"{{"tag_name":"v{version}","draft":false,"prerelease":{pre},"assets":[{}]}}"#,
            assets.join(",")
        )
    };
    let releases = [
        release("2.1.25156", false),
        release(newest, false),
        release("99.9.1", false),
        release("99.99.1", true),
    ];
    fs::create_dir_all(dir.join("api")).expect("create the API directory");
    fs::write(
        dir.join("api/winfsp-winfsp.json"),
        format!("[{}]", releases.join(",")),
    )
    .expect("write the listing");
}

/// Whether the release API is up, and what the release host sends (`None` is
/// a 504).
struct Host<'a> {
    api: bool,
    served: Option<&'a str>,
}

const UP: Host = Host {
    api: true,
    served: Some(PUBLISHED),
};
const HOST_DOWN: Host = Host {
    api: true,
    served: None,
};
const ALL_DOWN: Host = Host {
    api: false,
    served: None,
};
const FORGED: Host = Host {
    api: true,
    served: Some(TAMPERED),
};

/// An empty directory of this test's own, with 99.10.1 the newest release.
fn sandbox(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("winfsp-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the sandbox");
    fs::write(dir.join("env.sh"), STAND_INS).expect("write the stand-ins");
    publish(&dir, "99.10.1", Some(SHA256));
    dir
}

fn run(dir: &Path, script: &str, args: &[&str], host: &Host) -> Output {
    let _ = fs::remove_file(dir.join("output"));
    let api = if host.api {
        dir.join("api")
    } else {
        PathBuf::new()
    };
    Command::new("bash")
        .arg(root().join(script))
        .args(args)
        .current_dir(dir)
        .env("BASH_ENV", dir.join("env.sh"))
        .env("API", api)
        .env("SERVED", host.served.unwrap_or(""))
        .env("GITHUB_OUTPUT", dir.join("output"))
        .env("GITHUB_STEP_SUMMARY", dir.join("summary"))
        .env("GITHUB_RUN_ID", "4242")
        .output()
        .expect("run bash")
}

/// Everything a script printed.
fn said(out: &Output) -> String {
    let text = [out.stdout.as_slice(), out.stderr.as_slice()].concat();
    String::from_utf8_lossy(&text).into_owned()
}

/// A fetch that must succeed.
fn fetched(dir: &Path, host: &Host) -> String {
    let out = run(dir, FETCH, &[], host);
    assert!(out.status.success(), "{}", said(&out));
    said(&out)
}

/// A fetch that must stop the job, saying `why`.
fn refused(dir: &Path, host: &Host, why: &str) {
    let out = run(dir, FETCH, &[], host);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains(why), "{}", said(&out));
}

/// The MSIs left for the installer to bundle.
fn kept(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir.join(KEPT)) else {
        return Vec::new();
    };
    entries
        .map(|e| e.expect("a directory entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.ends_with(".record"))
        .collect()
}

/// The record build.ps1 reads: version, name, URL and SHA-256.
fn recorded(dir: &Path) -> Vec<String> {
    let text = fs::read_to_string(dir.join(RECORD)).expect("read the record");
    text.trim_end().split('\t').map(str::to_string).collect()
}

#[test]
fn the_newest_release_is_fetched_and_recorded() {
    let dir = sandbox("newest");
    let log = fetched(&dir, &UP);
    assert_eq!(kept(&dir), ["winfsp-99.10.1.msi"]);
    let url = "https://github.com/winfsp/winfsp/releases/download/v99.10.1/winfsp-99.10.1.msi";
    assert_eq!(
        recorded(&dir),
        ["99.10.1", "winfsp-99.10.1.msi", url, SHA256]
    );
    let summary = fs::read_to_string(dir.join("summary")).unwrap_or_default();
    for (place, text) in [("log", log), ("summary", summary)] {
        assert!(
            text.lines()
                .any(|l| l.contains("99.10.1") && l.contains(SHA256)),
            "the {place} does not record the version and its SHA-256: {text}"
        );
    }
}

#[test]
fn a_newer_release_replaces_the_kept_one() {
    let dir = sandbox("newer");
    fetched(&dir, &UP);
    publish(&dir, "99.20.1", Some(SHA256));
    fetched(&dir, &UP);
    assert_eq!(kept(&dir), ["winfsp-99.20.1.msi"]);
    assert_eq!(recorded(&dir)[0], "99.20.1");
}

#[test]
fn a_newest_that_cannot_be_verified_is_refused_whatever_is_kept() {
    for with_copy in [false, true] {
        let dir = sandbox(&format!("unverified-{with_copy}"));
        let mut left = Vec::new();
        if with_copy {
            fetched(&dir, &UP);
            left = kept(&dir);
        }
        publish(&dir, "99.20.1", Some(SHA256));
        refused(&dir, &FORGED, "does not match its checksum");
        assert_eq!(kept(&dir), left, "the forged MSI is left to be bundled");
        publish(&dir, "99.20.1", None);
        refused(&dir, &UP, "no SHA-256");
        assert_eq!(kept(&dir), left, "the unchecked MSI is left to be bundled");
    }
}

#[test]
fn an_outage_uses_the_verified_copy_and_says_so() {
    let dir = sandbox("outage");
    fetched(&dir, &UP);
    let before = recorded(&dir);
    fetched(&dir, &HOST_DOWN);
    // A newer release is listed, but its MSI cannot be downloaded; then
    // nothing answers at all.
    publish(&dir, "99.20.1", Some(SHA256));
    for host in [HOST_DOWN, ALL_DOWN] {
        let log = fetched(&dir, &host);
        assert!(
            log.lines()
                .any(|l| l.starts_with("::warning::") && l.contains("99.10.1")),
            "nothing warns that 99.10.1 is a kept copy: {log}"
        );
        assert_eq!(kept(&dir), ["winfsp-99.10.1.msi"]);
        assert_eq!(recorded(&dir), before);
    }
}

#[test]
fn a_kept_copy_that_does_not_verify_is_refused() {
    for host in [HOST_DOWN, ALL_DOWN] {
        let dir = sandbox(&format!("corrupt-{}", host.api));
        fetched(&dir, &UP);
        let msi = dir.join(KEPT).join("winfsp-99.10.1.msi");
        fs::write(&msi, TAMPERED).expect("corrupt the kept copy");
        refused(&dir, &host, "does not match its checksum");
        assert!(!msi.exists(), "the refused copy is left to be bundled");
    }
}

#[test]
fn an_outage_with_nothing_kept_stops_the_job() {
    for host in [HOST_DOWN, ALL_DOWN] {
        let dir = sandbox(&format!("nothing-{}", host.api));
        refused(&dir, &host, "no verified copy");
    }
}

/// The cache entry is named for the version it holds, so a new release is
/// saved; in an outage the name is one no entry has, and `restore-keys` finds
/// the last one kept.
#[test]
fn the_cache_key_follows_the_newest_version() {
    let dir = sandbox("key");
    for (host, expected) in [(UP, "99.10.1"), (ALL_DOWN, "4242")] {
        let out = run(&dir, KEY, &["winfsp"], &host);
        assert!(out.status.success(), "{}", said(&out));
        let key = fs::read_to_string(dir.join("output")).expect("the key is a step output");
        assert!(key.starts_with("key=") && key.contains(expected), "{key}");
    }
}

/// Lines that name WinFsp and hold a dotted version or a SHA-256, comments
/// aside.
fn fixed_versions(text: &str) -> Vec<String> {
    // The leading numbers of a word, so `2.1.25156.msi` is a version too.
    let is_version = |word: &str| {
        let number = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        word.trim_start_matches('v')
            .split('.')
            .take_while(number)
            .count()
            >= 2
    };
    let is_sha256 = |word: &str| word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit());
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && line.to_lowercase().contains("winfsp"))
        .filter(|line| {
            line.split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
                .map(|word| word.trim_matches('.'))
                .any(|word| is_version(word) || is_sha256(word))
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn a_fixed_version_is_recognised() {
    for fixed in [
        "$WinFspVersion = '2.1.25156'",
        "$WinFspMsiName = 'winfsp-2.1.25156.msi'",
        "$WinFspUrl = \"https://github.com/winfsp/winfsp/releases/download/v2.1/$name\"",
        &format!("$WinFspSha256 = '{SHA256}'"),
    ] {
        assert_eq!(fixed_versions(fixed).len(), 1, "{fixed}");
    }
    for free in [
        "# WinFsp 2.1.25156 in a comment",
        "key: newest-winfsp-msi-${{ steps.newest-winfsp.outputs.key }}",
        "file=\"^winfsp-(?<v>[0-9.]+)[.]msi\\$\" ;;",
    ] {
        assert_eq!(fixed_versions(free), Vec::<String>::new(), "{free}");
    }
}

#[test]
fn no_winfsp_version_is_written_down() {
    let mut fixed = Vec::new();
    for dir in ["installer", "scripts", ".github/workflows"] {
        for entry in fs::read_dir(root().join(dir)).unwrap_or_else(|e| panic!("read {dir}: {e}")) {
            let path = entry.expect("a directory entry").path();
            let script = path
                .extension()
                .is_some_and(|e| e == "ps1" || e == "sh" || e == "wxs" || e == "yml");
            if script {
                let text = fs::read_to_string(&path).expect("read a script");
                let found = fixed_versions(&text);
                fixed.extend(found.iter().map(|l| format!("{}: {l}", path.display())));
            }
        }
    }
    assert!(
        fixed.is_empty(),
        "these are fixed rather than resolved when the job runs:\n{}",
        fixed.join("\n")
    );
}

/// build.ps1 bundles only an MSI that matches its record and that Windows
/// accepts as signed by WinFsp's publisher, and never downloads one itself.
#[test]
fn the_installer_checks_the_winfsp_before_bundling_it() {
    let build = read(BUILD);
    let code: String = build
        .split_once("#>")
        .expect("build.ps1 opens with its help")
        .1
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| format!("{line}\n"))
        .collect();
    let bundled = code.find("Bundle.wxs").expect("build.ps1 builds a bundle");
    for needed in [
        "winfsp.record",
        "Get-FileHash -Algorithm SHA256",
        "Get-AuthenticodeSignature",
        "-ne 'Valid'",
        "Navimatics",
    ] {
        assert!(
            code.find(needed).is_some_and(|at| at < bundled),
            "{BUILD} has no {needed} before it builds the bundle"
        );
    }
    for around in ["Invoke-WebRequest", "without integrity check"] {
        assert!(!code.contains(around), "{BUILD} still has {around}");
    }
}

/// The release restores the kept MSI under the resolved version, fetches it,
/// and only then builds the installer. A run on a tag reads what `main` kept,
/// so keep-downloads.yml does the same.
#[test]
fn the_release_and_main_keep_the_msi_they_fetch() {
    for (name, then) in [
        ("release.yml", Some("installer\\build.ps1 -ExePath")),
        ("keep-downloads.yml", None),
    ] {
        let text = read(&format!(".github/workflows/{name}"));
        let steps: Vec<&str> = text.split("- name:").collect();
        let step = |what: &str| {
            steps
                .iter()
                .position(|step| step.contains(what))
                .unwrap_or_else(|| panic!("{name} has no step with `{what}`"))
        };
        let resolve = step(&format!("bash {KEY} winfsp"));
        let cache = step(&format!("path: {KEPT}\n"));
        let fetch = step(&format!("bash {FETCH}"));
        assert!(resolve < cache && cache < fetch, "{name}: out of order");
        for needed in ["uses: actions/cache@", ".outputs.key }}", "restore-keys:"] {
            assert!(
                steps[cache].contains(needed),
                "{name}: the cache step has no {needed}"
            );
        }
        for at in [resolve, fetch] {
            assert!(
                steps[at].contains("GH_TOKEN:"),
                "{name}: gh has no token in{}",
                steps[at]
            );
        }
        if let Some(build) = then {
            assert!(fetch < step(build), "{name}: the installer is built first");
        }
    }
}
