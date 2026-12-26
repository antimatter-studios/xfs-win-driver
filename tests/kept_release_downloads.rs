//! CI's release downloads survive GitHub's release storage being down (#38).
//!
//! Every release asset is served by one host, which has answered HTTP 504 for
//! longer than any retry spans. LLVM-MinGW and LLVM are resolved to their
//! newest release when a job runs and checked against the SHA-256 published
//! for them. The verified files are kept in `actions/cache` and used in an
//! outage, once they pass their recorded SHA-256 again. chore comes from
//! rust-fs-core's install-chore action, which is tested there; what is held
//! here is that nothing goes around it. These checks run the fetch scripts
//! with a stand-in release API and host, and read the workflows as text; they
//! need bash and jq, but no network and no Windows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FETCH_LLVM: &str = "scripts/fetch-llvm.sh";
const KEY: &str = "scripts/newest-key.sh";
/// Where the archives are kept, which `actions/cache` must carry.
const KEPT: &str = "tmp/kept-downloads";
const LLVM_ACTION: &str = "KyleMayes/install-llvm-action";
const CHORE_ACTION: &str = "antimatter-studios/rust-fs-core/.github/actions/install-chore@latest";

/// What the stand-in release host sends for every file.
const PUBLISHED: &str = "the published bytes\n";
const SHA256: &str = "0b61bacf1b9e06b3c5239fc37519c10ba314e426c59a3f441ebd875cecd44baf";
const TAMPERED: &str = "the tampered bytes!\n";

/// Stand-ins, read through `BASH_ENV`. `gh api` answers from
/// `$API/<owner>-<repo>.json` through the caller's own filter, or fails when
/// `$API` is empty; `gh attestation verify` does as `$ATTESTED` says; `curl`
/// sends `$SERVED`, or a 504 when it is empty.
const STAND_INS: &str = r#"gh() {
    local filter=. repo= arg
    if [ "$1" = attestation ]; then
        echo "attestation asked for: $*"
        [ "${ATTESTED:-yes}" = yes ]
        return
    fi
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
cygpath() { printf '%s\n' "$2"; }
7z() {
    local arg
    for arg in "$@"; do
        case "$arg" in -o*) mkdir -p "${arg#-o}/bin" && : > "${arg#-o}/bin/libclang.dll" ;; esac
    done
}
"#;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// A release as the API lists it; `digest` as it publishes it, or null.
fn release(repo: &str, tag: &str, pre: bool, files: &[&str], digest: Option<&str>) -> String {
    let digest = digest.map_or("null".to_string(), |d| format!("\"sha256:{d}\""));
    let assets: Vec<String> = files
        .iter()
        .map(|name| {
            format!(
                r#"{{"name":"{name}","digest":{digest},"browser_download_url":"https://github.com/{repo}/releases/download/{tag}/{name}"}}"#
            )
        })
        .collect();
    format!(
        r#"{{"tag_name":"{tag}","draft":false,"prerelease":{pre},"assets":[{}]}}"#,
        assets.join(",")
    )
}

/// Both projects' releases, listed oldest first so that taking the first is
/// wrong. LLVM 99.1.8 has no x86_64 archive: the newest a job can use is the
/// newest that has its file.
fn publish(api: &Path, digest: Option<&str>) {
    fs::create_dir_all(api).expect("create the API directory");
    let mingw = |tag: &str, pre| {
        let x64 = format!("llvm-mingw-{tag}-ucrt-x86_64.zip");
        let x86 = format!("llvm-mingw-{tag}-ucrt-i686.zip");
        let arm = format!("llvm-mingw-{tag}-ucrt-aarch64.zip");
        release("mstorsjo/llvm-mingw", tag, pre, &[&x64, &x86, &arm], digest)
    };
    let clang = |version: &str, pre, arches: &[&str]| {
        let files: Vec<String> = arches
            .iter()
            .map(|arch| format!("clang+llvm-{version}-{arch}-pc-windows-msvc.tar.zst"))
            .collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let tag = format!("llvmorg-{version}");
        release("llvm/llvm-project", &tag, pre, &files, digest)
    };
    let both = ["x86_64", "aarch64"];
    for (name, releases) in [
        (
            "mstorsjo-llvm-mingw",
            [
                mingw("20260421", false),
                mingw("20991231", true),
                mingw("20990102", false),
            ],
        ),
        (
            "llvm-llvm-project",
            [
                clang("18.1.8", false, &both),
                clang("99.1.7", false, &both),
                clang("99.1.8", false, &["aarch64"]),
            ],
        ),
    ] {
        let text = format!("[{}]", releases.join(","));
        fs::write(api.join(format!("{name}.json")), text).expect("write a listing");
    }
}

/// What the stand-ins answer: whether the release API is up, what the release
/// host sends (`None` is a 504), and whether LLVM's attestation holds.
struct Host<'a> {
    api: bool,
    served: Option<&'a str>,
    attested: bool,
}

const UP: Host = Host {
    api: true,
    served: Some(PUBLISHED),
    attested: true,
};
const HOST_DOWN: Host = Host { served: None, ..UP };
const ALL_DOWN: Host = Host {
    api: false,
    served: None,
    attested: false,
};

/// An empty directory of this test's own, with the stand-ins in it.
fn sandbox(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("kept-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the sandbox");
    fs::write(dir.join("env.sh"), STAND_INS).expect("write the stand-ins");
    publish(&dir.join("api"), Some(SHA256));
    dir
}

fn run(dir: &Path, script: &str, args: &[&str], host: &Host) -> Output {
    let _ = fs::remove_file(dir.join("output"));
    let _ = fs::remove_dir_all(dir.join("runner"));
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
        .env("ATTESTED", if host.attested { "yes" } else { "no" })
        .env("RUNNER_TEMP", dir.join("runner"))
        .env("GITHUB_PATH", dir.join("path"))
        .env("GITHUB_ENV", dir.join("env"))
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

/// The architectures the jobs build for, and the newest versions the
/// stand-in API has for each.
const ARCHES: [(&str, [&str; 2]); 3] = [
    ("x86_64", ["20990102", "99.1.7"]),
    ("i686", ["20990102", "99.1.7"]),
    ("aarch64", ["20990102", "99.1.8"]),
];

fn fetch(dir: &Path, arch: &str, host: &Host) -> Output {
    run(dir, FETCH_LLVM, &[arch], host)
}

/// The kept files whose content is `content`.
fn kept(dir: &Path, content: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir.join(KEPT)) else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| fs::read_to_string(path).is_ok_and(|text| text == content))
        .collect()
}

#[test]
fn the_newest_release_with_the_file_is_fetched_and_recorded() {
    for (arch, versions) in ARCHES {
        let dir = sandbox(&format!("newest-{arch}"));
        let out = fetch(&dir, arch, &UP);
        assert!(out.status.success(), "{arch}: {}", said(&out));
        assert_eq!(kept(&dir, PUBLISHED).len(), 2, "{arch}: {}", said(&out));
        let summary = fs::read_to_string(dir.join("summary")).unwrap_or_default();
        for version in versions {
            assert!(
                summary
                    .lines()
                    .any(|l| l.contains(version) && l.contains(SHA256)),
                "{arch}: the summary does not record {version}: {summary}"
            );
        }
    }
}

#[test]
fn a_verified_copy_is_used_when_the_host_answers_504() {
    for (arch, versions) in ARCHES {
        let dir = sandbox(&format!("outage-{arch}"));
        let healthy = fetch(&dir, arch, &UP);
        assert!(healthy.status.success(), "{arch}: {}", said(&healthy));
        let out = fetch(&dir, arch, &HOST_DOWN);
        assert!(out.status.success(), "{arch}, host: {}", said(&out));
        let out = fetch(&dir, arch, &ALL_DOWN);
        assert!(out.status.success(), "{arch}, API too: {}", said(&out));
        for version in versions {
            assert!(
                said(&out)
                    .lines()
                    .any(|l| l.starts_with("::warning::") && l.contains(version)),
                "{arch}: nothing warns that {version} is a kept copy: {}",
                said(&out)
            );
        }

        // A newer release is named, but its files cannot be downloaded.
        for listing in fs::read_dir(dir.join("api")).expect("read the listings") {
            let path = listing.expect("a listing").path();
            let newer = fs::read_to_string(&path)
                .expect("read a listing")
                .replace("20990102", "20990202")
                .replace("99.1.", "99.2.");
            fs::write(&path, newer).expect("publish a newer release");
        }
        let out = fetch(&dir, arch, &HOST_DOWN);
        assert!(out.status.success(), "{arch}, newer: {}", said(&out));
        assert_eq!(kept(&dir, PUBLISHED).len(), 2, "{arch}");
    }
}

#[test]
fn a_corrupt_kept_copy_is_refused() {
    for host in [HOST_DOWN, ALL_DOWN] {
        let dir = sandbox(&format!("corrupt-{}", host.api));
        let healthy = fetch(&dir, "x86_64", &UP);
        assert!(healthy.status.success(), "{}", said(&healthy));
        for file in kept(&dir, PUBLISHED) {
            fs::write(file, TAMPERED).expect("corrupt a kept copy");
        }
        let out = fetch(&dir, "x86_64", &host);
        assert!(!out.status.success(), "{}", said(&out));
        assert!(
            said(&out).contains("does not match its checksum"),
            "it must refuse the copy by its checksum: {}",
            said(&out)
        );
        assert_eq!(
            kept(&dir, TAMPERED),
            Vec::<PathBuf>::new(),
            "a refused copy is left to be used"
        );
        let repaired = fetch(&dir, "x86_64", &UP);
        assert!(repaired.status.success(), "{}", said(&repaired));
        assert_eq!(kept(&dir, PUBLISHED).len(), 2);
    }
}

#[test]
fn a_download_that_fails_its_checksum_stops_the_job_whatever_is_kept() {
    let dir = sandbox("tampered");
    let tampered = Host {
        served: Some(TAMPERED),
        ..UP
    };
    let out = fetch(&dir, "x86_64", &tampered);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(
        said(&out).contains("does not match its checksum"),
        "{}",
        said(&out)
    );
    assert_eq!(kept(&dir, TAMPERED), Vec::<PathBuf>::new());

    // An older verified copy does not excuse a newest that fails its check.
    let healthy = fetch(&dir, "x86_64", &UP);
    assert!(healthy.status.success(), "{}", said(&healthy));
    let listing = dir.join("api/mstorsjo-llvm-mingw.json");
    let newer = fs::read_to_string(&listing)
        .expect("read a listing")
        .replace("20990102", "20990202");
    fs::write(&listing, newer).expect("publish a newer release");
    let out = fetch(&dir, "x86_64", &tampered);
    assert!(!out.status.success(), "{}", said(&out));
}

#[test]
fn an_outage_with_no_copy_still_fails() {
    for host in [HOST_DOWN, ALL_DOWN] {
        let dir = sandbox(&format!("no-copy-{}", host.api));
        let out = fetch(&dir, "x86_64", &host);
        assert!(!out.status.success(), "{}", said(&out));
        assert!(said(&out).contains("no verified copy"), "{}", said(&out));
    }
}

#[test]
fn a_file_that_cannot_be_verified_is_refused() {
    let dir = sandbox("no-digest");
    publish(&dir.join("api"), None);
    let out = fetch(&dir, "x86_64", &UP);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("no SHA-256"), "{}", said(&out));

    // LLVM signs a build attestation for each archive.
    let dir = sandbox("attestation");
    let forged = Host {
        attested: false,
        ..UP
    };
    let out = fetch(&dir, "x86_64", &forged);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("attestation"), "{}", said(&out));
    let left = kept(&dir, PUBLISHED);
    assert!(
        !left.iter().any(|f| f.to_string_lossy().contains("99.1.7")),
        "a refused LLVM is left to be used: {left:?}"
    );
}

/// The cache entry is named for the versions it holds, so a new release is
/// saved; in an outage the name is one no entry has, and `restore-keys` finds
/// the last one kept.
#[test]
fn the_cache_key_follows_the_newest_versions() {
    let dir = sandbox("key");
    let key = |arch: &str, host: &Host| {
        let out = run(&dir, KEY, &["llvm", arch], host);
        assert!(out.status.success(), "{arch}: {}", said(&out));
        fs::read_to_string(dir.join("output")).expect("the key is a step output")
    };
    for (arch, versions) in ARCHES {
        let key = key(arch, &UP);
        assert!(key.starts_with("key="), "{key}");
        assert!(versions.iter().all(|v| key.contains(v)), "{arch}: {key}");
    }
    let unresolved = key("x86_64", &ALL_DOWN);
    assert!(unresolved.contains("4242"), "{unresolved}");
}

/// Every workflow and composite action, comments dropped, as (path, text).
fn workflow_files() -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut dirs = vec![root().join(".github")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
                let text = fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
                let code: Vec<&str> = text
                    .lines()
                    .filter(|line| !line.trim_start().starts_with('#'))
                    .collect();
                files.push((path.display().to_string(), code.join("\n")));
            }
        }
    }
    files
}

/// A workflow cut at each job, since no job sees what another installed.
fn jobs(text: &str) -> Vec<String> {
    let mut jobs = vec![String::new()];
    for line in text.lines() {
        let key = line.strip_prefix("  ").unwrap_or("");
        if key.ends_with(':') && !key.starts_with([' ', '-']) {
            jobs.push(String::new());
        }
        let job = jobs.last_mut().expect("there is always one");
        job.push_str(line);
        job.push('\n');
    }
    jobs
}

/// What a job does to get a toolchain past the kept copies.
fn ways_around(job: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut cached = false;
    for step in job.split("- name:") {
        for line in step.lines().map(str::trim) {
            // This repository's own release is what release.yml publishes, and
            // chore has a check of its own below.
            if line.contains("/releases/download/")
                && !line.contains("$env:GITHUB_REPOSITORY/")
                && !line.contains("antimatter-studios/chore/")
            {
                found.push(line.to_string());
            }
            // It downloads with no checksum and nothing to fall back on.
            if line.contains(LLVM_ACTION) {
                found.push(line.to_string());
            }
        }
        if step.contains("uses: actions/cache@") && step.contains(&format!("path: {KEPT}\n")) {
            cached = true;
            if !step.contains(".outputs.key }}") || !step.contains("restore-keys:") {
                found.push(format!("{KEPT} is cached under a fixed key: {step}"));
            }
        }
        if step.contains(&format!("bash {FETCH_LLVM}")) && !cached {
            found.push(format!("runs {FETCH_LLVM} with no cache of {KEPT}"));
        }
    }
    found
}

#[test]
fn a_way_around_the_kept_copies_is_recognised() {
    let raw = "$url = \"https://github.com/mstorsjo/llvm-mingw/releases/download/1/a.zip\"";
    let own = "$base = \"https://github.com/$env:GITHUB_REPOSITORY/releases/download/v1\"";
    let action = format!("- name: x\n  uses: {LLVM_ACTION}@v2\n");
    let fetch = format!("- name: y\n  run: bash {FETCH_LLVM} x86_64\n");
    let fixed = format!("- name: z\n  uses: actions/cache@v4\n  with:\n    path: {KEPT}\n");
    let cache = format!("{fixed}    key: a-${{{{ steps.b.outputs.key }}}}\n    restore-keys: a-\n");
    for (job, expected) in [
        (raw.to_string(), 1),
        (own.to_string(), 0),
        (action, 1),
        (fetch.clone(), 1),
        (format!("{fixed}{fetch}"), 1),
        (format!("{cache}{fetch}"), 0),
        (format!("{fetch}{cache}"), 1),
    ] {
        assert_eq!(ways_around(&job).len(), expected, "{job}");
    }
}

#[test]
fn no_job_goes_around_the_kept_copies() {
    let files = workflow_files();
    let mut around = Vec::new();
    for (path, text) in &files {
        for job in jobs(text) {
            around.extend(ways_around(&job).iter().map(|w| format!("{path}: {w}")));
        }
    }
    assert!(
        around.is_empty(),
        "these fail the job when the release host is down:\n{}",
        around.join("\n")
    );
    for name in ["ci.yml", "matrix.yml", "release.yml", "keep-downloads.yml"] {
        assert!(
            files
                .iter()
                .any(|(path, text)| path.ends_with(name) && text.contains(FETCH_LLVM)),
            "{name} does not run {FETCH_LLVM}"
        );
    }
}

/// A run on a tag cannot read what a run on another tag kept, only what a run
/// on `main` did. release.yml runs on tags, so `main` keeps its files for it,
/// on a schedule, because GitHub drops an entry unused for seven days.
#[test]
fn main_keeps_every_file_the_release_needs() {
    let files = workflow_files();
    let (_, keeper) = files
        .iter()
        .find(|(path, _)| path.ends_with("keep-downloads.yml"))
        .expect("there is no workflow keep-downloads.yml");
    assert!(
        keeper.contains("schedule:") && keeper.contains("branches: [main]"),
        "keep-downloads.yml must run on main and on a schedule"
    );
    for (arch, _) in ARCHES {
        assert!(keeper.contains(arch), "main never keeps {arch}'s LLVM");
    }
}

/// What a job does to get chore some other way.
fn ways_around_the_installer(job: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut installed = false;
    for line in job.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        let command = line.trim_start_matches("- ").trim_start_matches("run: ");
        if line.contains("install-chore") {
            installed = true;
            if !line.ends_with(&format!("uses: {CHORE_ACTION}")) {
                found.push(format!("not {CHORE_ACTION}: {line}"));
            }
        } else if line.contains("antimatter-studios/chore") {
            found.push(format!("downloads chore itself: {line}"));
        } else if command.starts_with("chore ") && !installed {
            found.push(format!("runs chore before installing it: {line}"));
        }
    }
    found
}

#[test]
fn each_way_around_the_action_is_recognised() {
    let good = format!("# antimatter-studios/chore\n- uses: {CHORE_ACTION}\n- run: chore siblings");
    assert_eq!(ways_around_the_installer(&good), Vec::<String>::new());
    for bad in [
        "curl --retry 5 https://github.com/antimatter-studios/chore/releases/download/v1/a",
        "gh release download -R antimatter-studios/chore",
        "- uses: ./.github/actions/install-chore",
        "- uses: antimatter-studios/rust-fs-core/.github/actions/install-chore@v0.7.1",
        "- run: chore siblings",
    ] {
        assert_eq!(ways_around_the_installer(bad).len(), 1, "{bad}");
    }
    let two = format!("jobs:\n  a:\n    - uses: {CHORE_ACTION}\n  b:\n    - run: chore siblings");
    let found: Vec<String> = jobs(&two)
        .iter()
        .flat_map(|job| ways_around_the_installer(job))
        .collect();
    assert_eq!(found.len(), 1, "one job's chore is not another's");
}

#[test]
fn every_job_gets_chore_from_the_family_installer() {
    let files = workflow_files();
    let mut around = Vec::new();
    for (path, text) in &files {
        for job in jobs(text) {
            let ways = ways_around_the_installer(&job);
            around.extend(ways.iter().map(|w| format!("{path}: {w}")));
        }
    }
    assert!(
        around.is_empty(),
        "use {CHORE_ACTION}:\n{}",
        around.join("\n")
    );
    assert!(
        files.iter().any(|(_, text)| text.contains(CHORE_ACTION)),
        "no workflow installs chore; the guard is looking in the wrong place"
    );
}
