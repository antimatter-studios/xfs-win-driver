//! The README names only the subcommands that work off Windows as
//! cross-platform (#51).
//!
//! It listed `watch` beside `info`, `ls` and `cat`. Off Windows `watch` is a
//! stub in winfsp-fs-skeleton that watches nothing.

use std::collections::BTreeSet;

const README: &str = include_str!("../README.md");

/// The backticked names in the parentheses just before "work cross-platform".
fn documented_as_cross_platform() -> BTreeSet<&'static str> {
    let (before, _) = README
        .split_once(") work cross-platform")
        .expect("README no longer says which subcommands \"work cross-platform\"");
    let (_, list) = before
        .rsplit_once('(')
        .expect("README lists no subcommands before \"work cross-platform\"");
    list.split('`').skip(1).step_by(2).collect()
}

/// `info`, `ls` and `cat` only read an image, which needs nothing of Windows.
#[test]
fn the_readme_calls_only_the_image_readers_cross_platform() {
    assert_eq!(
        documented_as_cross_platform(),
        BTreeSet::from(["info", "ls", "cat"]),
        "README's \"work cross-platform\" list (left) is not the subcommands that work off Windows (right)"
    );
}
