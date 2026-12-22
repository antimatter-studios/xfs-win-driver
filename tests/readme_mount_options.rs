//! Every option the README gives for `xfs mount` is one the command has.
//!
//! The README offered `--scratch-rebuild`, which this driver has never
//! had, as the way to keep a large write (#42). Someone who followed it
//! got an argument error. `xfs mount --help` is written by the argument
//! definitions themselves, so it is what the README is held to.

use std::collections::BTreeSet;
use std::process::Command;

const README: &str = include_str!("../README.md");

/// Options the README names that belong to `cargo test`, not to `xfs`.
const CARGO_OPTIONS: &[&str] = &["--ignored"];

/// The long options in `text`: each word that starts with `--`, without
/// the punctuation after it.
fn long_options(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split_whitespace().filter_map(|word| {
        let name = word.strip_prefix("--")?;
        let end = name
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .unwrap_or(name.len());
        (end > 0).then(|| format!("--{}", &name[..end]))
    })
}

/// The options `markdown` gives for `xfs mount`, each with its line
/// number: those on an `xfs mount` command line in a code block, and
/// those in inline code that is an option on its own (`--part N`) or a
/// `mount` command (`mount %2 --drive %1`).
fn mount_options(markdown: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut in_block = false;
    for (i, line) in markdown.lines().enumerate() {
        let number = i + 1;
        if line.trim_start().starts_with("```") {
            in_block = !in_block;
            continue;
        }
        if in_block {
            if line.trim_start().starts_with("xfs mount") {
                found.extend(long_options(line).map(|o| (number, o)));
            }
            continue;
        }
        let parts: Vec<&str> = line.split('`').collect();
        assert!(
            parts.len() % 2 == 1,
            "line {number} has an unclosed backtick, so its options cannot be read: {line}"
        );
        for code in parts.iter().skip(1).step_by(2).map(|c| c.trim()) {
            let is_mount = ["--", "mount ", "xfs mount "]
                .iter()
                .any(|p| code.starts_with(p));
            if is_mount {
                found.extend(long_options(code).map(|o| (number, o)));
            }
        }
    }
    assert!(!in_block, "a code block is never closed");
    found.retain(|(_, o)| !CARGO_OPTIONS.contains(&o.as_str()));
    found
}

/// The options `xfs mount --help` lists. An entry's line starts with the
/// option; the prose under it does not count.
fn listed_by_help() -> BTreeSet<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_xfs"))
        .args(["mount", "--help"])
        .output()
        .expect("run the xfs binary");
    assert!(
        out.status.success(),
        "`xfs mount --help` exited {}",
        out.status
    );
    String::from_utf8(out.stdout)
        .expect("the help is UTF-8")
        .lines()
        .map(str::trim_start)
        .filter(|l| l.starts_with('-'))
        .flat_map(|l| long_options(l).take(1).collect::<Vec<_>>())
        .collect()
}

#[test]
fn every_mount_option_in_the_readme_is_listed_by_mount_help() {
    let listed = listed_by_help();
    let given = mount_options(README);

    // Both readers found what is certainly there, so an empty list below
    // means agreement and not a parser that read nothing.
    assert!(listed.contains("--drive"), "help lists {listed:?}");
    assert!(
        given.iter().any(|(_, o)| o == "--drive"),
        "the README gives {given:?}"
    );

    let unknown: Vec<String> = given
        .iter()
        .filter(|(_, o)| !listed.contains(o))
        .map(|(line, o)| format!("README.md:{line}: {o}"))
        .collect();
    assert!(
        unknown.is_empty(),
        "`xfs mount --help` does not list these options the README gives:\n{}\nit lists {listed:?}",
        unknown.join("\n")
    );
}

#[test]
fn options_are_read_from_command_lines_and_inline_code_only() {
    let markdown = "\
Use `--part N`, or append ` --ro` to `mount %2 --drive %1`.
Not these: --prose, `cargo test --features mount`, `--ignored`.
```
xfs mount a.img --scratch-sidecar=x.json
cargo build --release
```
";
    let options: Vec<(usize, String)> = mount_options(markdown);
    let expected = [
        (1, "--part"),
        (1, "--ro"),
        (1, "--drive"),
        (4, "--scratch-sidecar"),
    ];
    assert_eq!(options, expected.map(|(n, o)| (n, o.to_string())));
}
