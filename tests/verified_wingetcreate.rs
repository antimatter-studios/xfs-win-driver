//! The winget submission runs only a verified wingetcreate (#55).
//!
//! wingetcreate is run holding a token that can push to the winget-pkgs fork,
//! and the newest one is taken at each release, so no checksum can be pinned
//! here. What is held is that the file is checked against the SHA-256 its
//! publisher's release lists for it before it runs. These checks run the
//! submission with a stand-in `curl` that serves a stand-in wingetcreate, and a
//! stand-in `gh` for the sync of the winget-pkgs fork, which uses the token
//! too; they need bash, jq and openssl, but no network, no token and no Windows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SUBMIT: &str = "scripts/submit-winget.sh";
const TOKEN: &str = "stand-in-winget-token";
const API_TOKEN: &str = "stand-in-api-token";
const NEWEST: &str = "v9.8.7.6";

/// The stand-in wingetcreate records that it ran, and with what.
const PUBLISHED: &str = "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$RAN\"\nexit \"$EXITS\"\n";
/// The same program, but not the published bytes.
const TAMPERED: &str = "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$RAN\"\nexit \"$EXITS\"\n# tampered\n";

/// Defines `curl` for the script under test, read through `BASH_ENV`. It
/// logs its arguments and serves three files: `package`, for the package's
/// directory in winget-pkgs, with status `$PACKAGE`; `release.json`, for the
/// newest wingetcreate release; and `served`, for any other address. The first
/// `$FAILURES` attempts at the file `$FAILING` answer 504. Like the real one,
/// it tries again only when told to with `--retry N --retry-all-errors`, takes
/// an error status for a failure only with `-f`, and prints the status for `-w`.
const CURL: &str = r#"curl() {
    local out= url= retries=0 all=0 fail=0 write= body status tries
    printf '%s\n' "$*" >> "$SANDBOX/curl.log"
    while [ $# -gt 0 ]; do
        case "$1" in
            -o | --output) out="$2"; shift ;;
            -w | --write-out) write="$2"; shift ;;
            -H | --header | --retry-delay) shift ;;
            --retry) retries="$2"; shift ;;
            --retry-all-errors) all=1 ;;
            --fail) fail=1 ;;
            --*) ;;
            -*f*) fail=1 ;;
            https://*) url="$1" ;;
        esac
        shift
    done
    [ "$all" = 1 ] || retries=0
    case "$url" in
        https://api.github.com/repos/microsoft/winget-pkgs/contents/manifests/a/AntimatterStudios/xfs-win-driver)
            body=package ;;
        https://api.github.com/repos/microsoft/winget-create/releases/latest)
            body=release.json ;;
        *) body=served ;;
    esac
    tries="$SANDBOX/tries-$body"
    while :; do
        printf x >> "$tries"
        status=200
        [ "$body" != package ] || status="$PACKAGE"
        if [ "$body" = "$FAILING" ] && [ "$(wc -c < "$tries")" -le "$FAILURES" ]; then
            status=504
        fi
        [ "$status" = 504 ] && [ "$retries" -gt 0 ] || break
        retries=$((retries - 1))
    done
    [ -z "$write" ] || printf '%s' "$status"
    if [ "$status" -ge 400 ] && [ "$fail" = 1 ]; then
        echo "curl: (22) The requested URL returned error: $status" >&2
        return 22
    fi
    if [ -n "$out" ]; then cat "$SANDBOX/$body" > "$out"; else cat "$SANDBOX/$body"; fi
}
sleep() { :; }
"#;

/// Defines `gh` the same way. It logs its arguments and the token it was
/// given, names the token's user, and fails the subcommand `$GH_FAILING`.
const GH: &str = r#"gh() {
    printf '%s %s\n' "${GH_TOKEN:-none}" "$*" >> "$SANDBOX/gh.log"
    [ "$1" != "$GH_FAILING" ] || return 1
    [ "$1" != api ] || echo octo
}
"#;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// What a submission meets. The default is the published wingetcreate, a
/// package winget-pkgs knows, and no failure.
struct Case {
    /// The digest the release lists, as JSON; `None` for `PUBLISHED`'s own.
    digest: Option<&'static str>,
    served: &'static str,
    /// The file `curl` fails to serve, and how many times.
    failing: (&'static str, u32),
    /// The status winget-pkgs answers for the package.
    package: u32,
    token: &'static str,
    /// The `gh` subcommand that fails.
    gh_failing: &'static str,
    /// The status wingetcreate exits with.
    exits: i32,
}

impl Default for Case {
    fn default() -> Self {
        Case {
            digest: None,
            served: PUBLISHED,
            failing: ("", 0),
            package: 200,
            token: TOKEN,
            gh_failing: "",
            exits: 0,
        }
    }
}

struct Submission {
    dir: PathBuf,
    out: Output,
}

impl Submission {
    /// The arguments wingetcreate ran with, or `None` when it never ran.
    fn ran(&self) -> Option<Vec<String>> {
        let args = fs::read_to_string(self.dir.join("ran")).ok()?;
        Some(args.lines().map(str::to_string).collect())
    }

    fn said(&self) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&self.out.stdout),
            String::from_utf8_lossy(&self.out.stderr)
        )
    }

    fn curls(&self) -> String {
        fs::read_to_string(self.dir.join("curl.log")).unwrap_or_default()
    }

    /// Every `gh` call: the token it was given, then its arguments.
    fn ghs(&self) -> String {
        fs::read_to_string(self.dir.join("gh.log")).unwrap_or_default()
    }

    /// It failed, saying `why`, before anything used the token.
    fn assert_refused(&self, why: &str) {
        assert_eq!(self.ghs(), "", "the token was used: {}", self.said());
        assert_eq!(self.ran(), None, "wingetcreate ran: {}", self.said());
        assert!(!self.out.status.success(), "{}", self.said());
        assert!(self.said().contains(why), "not {why:?}: {}", self.said());
    }

    /// It passed with a notice, and wingetcreate was not even downloaded.
    fn assert_not_submitted(&self) {
        assert!(self.out.status.success(), "{}", self.said());
        assert!(self.said().contains("::notice::"), "{}", self.said());
        assert_eq!(self.ran(), None);
        assert_eq!(self.ghs(), "");
        assert!(!self.curls().contains("winget-create"), "{}", self.curls());
    }
}

/// The SHA-256 of `PUBLISHED`, from the platform's own tool.
fn published_digest(dir: &Path) -> String {
    let file = dir.join("published");
    fs::write(&file, PUBLISHED).expect("write the published bytes");
    let out = Command::new("openssl")
        .args(["dgst", "-sha256", "-r"])
        .arg(&file)
        .output()
        .expect("run openssl");
    assert!(out.status.success(), "{out:?}");
    let digest: String = String::from_utf8_lossy(&out.stdout)
        .chars()
        .take(64)
        .collect();
    assert!(digest.chars().all(|c| c.is_ascii_hexdigit()), "{digest}");
    digest
}

/// The release API's answer, with `digest` as wingetcreate.exe's JSON value.
/// The other assets come first, with digests of their own.
fn release(digest: &str) -> String {
    let base = format!("https://github.com/microsoft/winget-create/releases/download/{NEWEST}");
    let other = format!("\"sha256:{}\"", "0".repeat(64));
    format!(
        r#"{{"tag_name":"{NEWEST}","assets":[
{{"name":"bundle.msixbundle","digest":{other},"browser_download_url":"{base}/bundle.msixbundle"}},
{{"name":"wingetcreate.exe.txt","digest":{other},"browser_download_url":"{base}/wingetcreate.exe.txt"}},
{{"name":"wingetcreate.exe","digest":{digest},"browser_download_url":"{base}/wingetcreate.exe"}}]}}"#
    )
}

/// Submits v1.2.3 from a sandbox of this test's own.
fn submit(name: &str, case: Case) -> Submission {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("wingetcreate-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the sandbox");
    let listed = match case.digest {
        Some(json) => json.to_string(),
        None => format!("\"sha256:{}\"", published_digest(&dir)),
    };
    fs::write(dir.join("release.json"), release(&listed)).expect("write release.json");
    fs::write(dir.join("package"), "[]").expect("write the package's directory");
    fs::write(dir.join("served"), case.served).expect("write the served file");
    fs::write(dir.join("tools.sh"), format!("{CURL}{GH}")).expect("write the stand-ins");
    let out = Command::new("bash")
        .arg(root().join(SUBMIT))
        .arg("v1.2.3")
        .current_dir(&dir)
        .env("BASH_ENV", dir.join("tools.sh"))
        .env("SANDBOX", &dir)
        .env("RAN", dir.join("ran"))
        .env("GH_FAILING", case.gh_failing)
        .env_remove("GH_TOKEN")
        .env("EXITS", case.exits.to_string())
        .env("PACKAGE", case.package.to_string())
        .env("FAILING", case.failing.0)
        .env("FAILURES", case.failing.1.to_string())
        .env("GITHUB_REPOSITORY", "o/r")
        .env("WINGET_TOKEN", case.token)
        .env("GITHUB_API_TOKEN", API_TOKEN)
        .output()
        .expect("run bash");
    Submission { dir, out }
}

#[test]
fn the_published_wingetcreate_submits_the_version() {
    let s = submit("published", Case::default());
    assert!(s.out.status.success(), "{}", s.said());
    let base = "https://github.com/o/r/releases/download/v1.2.3/xfs-win-driver-1.2.3";
    let want = [
        "update".to_string(),
        "AntimatterStudios.xfs-win-driver".to_string(),
        "--version".to_string(),
        "1.2.3".to_string(),
        "--urls".to_string(),
        format!("{base}-x64-Setup.exe|x64"),
        format!("{base}-x86-Setup.exe|x86"),
        format!("{base}-arm64-Setup.exe|arm64"),
        "--submit".to_string(),
        "--token".to_string(),
        TOKEN.to_string(),
    ];
    assert_eq!(s.ran().as_deref(), Some(&want[..]), "{}", s.said());
    assert!(
        s.said().contains(NEWEST),
        "its version is logged: {}",
        s.said()
    );
    for token in [TOKEN, API_TOKEN] {
        assert!(!s.said().contains(token), "a token is printed");
    }
    assert!(
        !s.curls().contains(TOKEN),
        "a download is sent the winget token"
    );
    for line in s.curls().lines().filter(|l| l.contains(API_TOKEN)) {
        assert!(
            line.contains("https://api.github.com/"),
            "the API token is sent elsewhere: {line}"
        );
    }
}

/// wingetcreate submits from the token user's fork, and refuses one that has
/// fallen behind winget-pkgs.
#[test]
fn the_fork_is_synced_before_the_submission() {
    let s = submit("synced", Case::default());
    let want = format!(
        "{TOKEN} api user --jq .login\n\
         {TOKEN} repo sync octo/winget-pkgs --source microsoft/winget-pkgs --branch master\n"
    );
    assert_eq!(s.ghs(), want, "{}", s.said());
    for failing in ["api", "repo"] {
        let case = Case {
            gh_failing: failing,
            ..Case::default()
        };
        let s = submit(&format!("unsynced-{failing}"), case);
        assert!(!s.out.status.success(), "{failing}: {}", s.said());
        assert_eq!(s.ran(), None, "{failing}: {}", s.said());
    }
}

#[test]
fn a_wingetcreate_that_is_not_the_published_one_never_runs() {
    let case = Case {
        served: TAMPERED,
        ..Case::default()
    };
    submit("tampered", case).assert_refused("does not match");
}

#[test]
fn a_wingetcreate_with_no_published_digest_never_runs() {
    for (name, digest) in [
        ("null-digest", "null"),
        ("empty-digest", "\"\""),
        ("other-digest", "\"md5:d41d8cd98f00b204e9800998ecf8427e\""),
    ] {
        let case = Case {
            digest: Some(digest),
            ..Case::default()
        };
        submit(name, case).assert_refused("no SHA-256");
    }
}

#[test]
fn a_transient_failure_is_retried() {
    for file in ["package", "release.json", "served"] {
        let case = Case {
            failing: (file, 3),
            ..Case::default()
        };
        let s = submit(&format!("transient-{file}"), case);
        assert!(s.out.status.success(), "{file}: {}", s.said());
        assert!(s.ran().is_some(), "{file}: {}", s.said());
    }
}

#[test]
fn an_outage_fails_the_submission() {
    for file in ["package", "release.json", "served"] {
        let case = Case {
            failing: (file, 1000),
            ..Case::default()
        };
        submit(&format!("outage-{file}"), case).assert_refused("cannot be");
    }
}

#[test]
fn a_submission_wingetcreate_fails_is_a_failure() {
    let case = Case {
        exits: 3,
        ..Case::default()
    };
    let s = submit("exits", case);
    assert!(s.ran().is_some(), "{}", s.said());
    assert_eq!(s.out.status.code(), Some(3), "{}", s.said());
}

#[test]
fn without_a_token_nothing_is_downloaded() {
    let case = Case {
        token: "",
        ..Case::default()
    };
    let s = submit("no-token", case);
    s.assert_not_submitted();
    assert_eq!(s.curls(), "");
}

/// Only winget-pkgs saying the package is not there is taken for that.
#[test]
fn a_package_winget_does_not_have_yet_is_not_submitted() {
    let absent = Case {
        package: 404,
        ..Case::default()
    };
    submit("absent", absent).assert_not_submitted();
    let refused = Case {
        package: 403,
        ..Case::default()
    };
    submit("refused", refused).assert_refused("cannot be");
}

/// The lines of a workflow that fetch or run wingetcreate themselves,
/// comments and messages aside.
fn ways_around(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter(|line| {
            line.contains("wingetcreate.exe")
                || line.contains("aka.ms/wingetcreate")
                || line.contains("winget-create/releases")
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn the_release_submits_only_through_the_script() {
    assert_eq!(
        ways_around(
            "# wingetcreate.exe\nInvoke-WebRequest https://aka.ms/wingetcreate/latest\n\
             .\\wingetcreate.exe update"
        )
        .len(),
        2
    );
    let dir = root().join(".github/workflows");
    let mut around = Vec::new();
    for entry in fs::read_dir(&dir).expect("read the workflows") {
        let path = entry.expect("a workflow").path();
        let text = fs::read_to_string(&path).expect("read a workflow");
        around.extend(
            ways_around(&text)
                .iter()
                .map(|w| format!("{}: {w}", path.display())),
        );
    }
    assert!(
        around.is_empty(),
        "these run wingetcreate unverified; use {SUBMIT}:\n{}",
        around.join("\n")
    );
    let release = fs::read_to_string(dir.join("release.yml")).expect("read release.yml");
    let winget = release.split("\n  winget:\n").nth(1).expect("a winget job");
    let live: Vec<&str> = winget
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .collect();
    let submits = live
        .iter()
        .position(|l| l.contains(&format!("bash {SUBMIT}")))
        .unwrap_or_else(|| panic!("the winget job does not run {SUBMIT}"));
    assert!(
        live[..submits]
            .iter()
            .any(|l| l.contains("uses: actions/checkout@")),
        "the winget job runs {SUBMIT} without checking the repository out first"
    );
}
