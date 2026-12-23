//! A newer push to a pull request cancels its older CI run, and nothing else
//! is ever cancelled.
//!
//! A superseded run's answer is about a commit nobody will merge, and until
//! it is cancelled it holds its place in the queue for a hosted runner. Two
//! kinds of run must survive a later one:
//!
//! - The run of a pull request titled "red:". It holds only its failing test
//!   and its run is the red evidence, so the push that adds the fix must not
//!   cancel it. Each such push is a group of its own commit: GitHub keeps one
//!   pending run per group even with cancelling off, so a second push sharing
//!   the group would replace a red run still waiting for a runner.
//! - Every run that is not a pull request's: a push to main, the merge queue,
//!   a manual run. Each is a group of its own run, for the same reason.
//!
//! The workflow is read as text, so this runs on any host.

use std::fs;
use std::path::Path;

/// The lines of `ci.yml`'s top-level `concurrency:` block, unindented.
fn concurrency_block() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows/ci.yml");
    let text =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    let mut lines = text.lines().skip_while(|l| *l != "concurrency:");
    assert!(
        lines.next().is_some(),
        "ci.yml has no top-level concurrency block, so a newer push never cancels an older run"
    );
    lines
        .take_while(|l| l.starts_with(' ') || l.starts_with('\t'))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn only_a_pull_requests_run_is_cancelled_and_never_a_red_one() {
    let block = concurrency_block();
    assert!(
        block.contains(
            "cancel-in-progress: ${{ github.event_name == 'pull_request' && !startsWith(github.event.pull_request.title, 'red:') }}"
        ),
        "ci.yml must cancel only a pull request's superseded run, never a red: pull request's:\n{block}"
    );
}

#[test]
fn each_push_to_a_red_pull_request_is_a_group_of_its_own_commit() {
    let block = concurrency_block();
    assert!(
        block.contains(
            "startsWith(github.event.pull_request.title, 'red:') && format('-red-{0}', github.event.pull_request.head.sha) || ''"
        ),
        "ci.yml must give each push to a red: pull request a group of its own commit:\n{block}"
    );
}

#[test]
fn a_pull_request_is_one_group_and_every_other_run_is_its_own() {
    let block = concurrency_block();
    assert!(
        block.contains(
            "group: ci-${{ github.event_name == 'pull_request' && github.ref || github.run_id }}"
        ),
        "ci.yml must group a pull request's runs by its ref, and any other run by its own id:\n{block}"
    );
}
