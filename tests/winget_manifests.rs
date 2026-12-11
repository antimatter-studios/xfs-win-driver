//! The winget manifests name installers this repository actually publishes
//! (#31).
//!
//! winget downloads each `InstallerUrl` and compares it with its
//! `InstallerSha256`, so a URL on the wrong host, owner or repository fails
//! every install, and nothing in the build notices. The manifests named
//! `github.com/AntimatterStudios/...`, which answers 404; the repository is
//! `antimatter-studios/xfs-win-driver`. These checks read the files as text
//! and need no Windows.

use std::fs;
use std::path::{Path, PathBuf};

/// Where every installer this repository publishes is downloaded from.
const RELEASES: &str = "https://github.com/antimatter-studios/xfs-win-driver/releases/download/";

fn yaml_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            yaml_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "yaml" || x == "yml") {
            out.push(path);
        }
    }
}

/// Every `InstallerUrl` value in `winget/`, with the file and line it is on.
fn installer_urls() -> Vec<(String, String)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("winget");
    let mut files = Vec::new();
    yaml_files(&root, &mut files);
    files.sort();
    let mut urls = Vec::new();
    for file in files {
        let text =
            fs::read_to_string(&file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        for (n, line) in text.lines().enumerate() {
            let line = line.trim_start().trim_start_matches("- ");
            if let Some(value) = line.strip_prefix("InstallerUrl:") {
                let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
                urls.push((format!("{}:{}", file.display(), n + 1), value.to_string()));
            }
        }
    }
    urls
}

#[test]
fn every_winget_installer_url_is_this_repositorys_release_download() {
    let urls = installer_urls();
    // A guard that finds nothing to check passes for the wrong reason.
    assert!(
        !urls.is_empty(),
        "no InstallerUrl found under winget/: the manifests moved, and this guard must follow them"
    );
    let wrong: Vec<String> = urls
        .iter()
        .filter(|(_, url)| {
            !url.starts_with(RELEASES)
                || url[RELEASES.len()..]
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .count()
                    != 2
        })
        .map(|(at, url)| format!("{at}: {url}"))
        .collect();
    assert!(
        wrong.is_empty(),
        "these InstallerUrl values are not {RELEASES}<tag>/<asset>:\n{}",
        wrong.join("\n")
    );
}
