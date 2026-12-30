//! Every check `main` requires is reported, whatever a pull request changes,
//! and only a change known to be documentation skips the work (#35).
//!
//! GitHub accepts a skipped job as a passed required check, under the job's
//! own name. A skipped job that CALLS a workflow reports only itself: the
//! jobs inside it never exist, and a required `caller / job` check is waited
//! for until the pull request is closed. So the caller always runs, and the
//! called jobs decide for themselves.
//!
//! Because a skip counts as a pass, the skip has to be earned: only a
//! `changes` job that succeeded and answered `false` earns it. A code change,
//! a failed `changes` job and an empty answer all run everything.
//!
//! The workflows are read as text and their conditions evaluated here, so
//! this runs on any host. A condition this file cannot evaluate fails.

use std::fs;
use std::path::Path;

const CI: &str = ".github/workflows/ci.yml";

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    text.replace('\r', "")
}

/// What the `changes` job left behind.
#[derive(Clone, Copy, Debug)]
struct Changes {
    succeeded: bool,
    code: &'static str,
}

const DOCUMENTATION: Changes = Changes {
    succeeded: true,
    code: "false",
};

/// Everything that is not a change known to be documentation.
const NOT_DOCUMENTATION: [Changes; 5] = [
    // A code change.
    Changes {
        succeeded: true,
        code: "true",
    },
    // `changes` succeeded and decided nothing.
    Changes {
        succeeded: true,
        code: "",
    },
    // `changes` failed before it decided.
    Changes {
        succeeded: false,
        code: "",
    },
    // `changes` answered `false` and then failed.
    Changes {
        succeeded: false,
        code: "false",
    },
    // `changes` answered something else.
    Changes {
        succeeded: true,
        code: "unknown",
    },
];

#[derive(Debug)]
struct Job {
    id: String,
    lines: Vec<String>,
}

impl Job {
    /// The value of a key of the job itself, not of one of its steps.
    fn key(&self, key: &str) -> Option<&str> {
        let prefix = format!("    {key}:");
        self.lines
            .iter()
            .find_map(|l| l.strip_prefix(&prefix))
            .map(str::trim)
    }

    /// The value the job passes to the workflow it calls.
    fn passes(&self, input: &str) -> Option<&str> {
        let prefix = format!("      {input}:");
        self.lines
            .iter()
            .skip_while(|l| *l != "    with:")
            .find_map(|l| l.strip_prefix(&prefix))
            .map(str::trim)
    }
}

fn jobs(workflow: &str) -> Vec<Job> {
    let text = read(workflow);
    let (_, body) = text
        .split_once("\njobs:\n")
        .unwrap_or_else(|| panic!("{workflow} has no jobs"));
    let mut found: Vec<Job> = Vec::new();
    for line in body.lines() {
        let id = line
            .strip_prefix("  ")
            .filter(|l| !l.starts_with([' ', '#']))
            .and_then(|l| l.strip_suffix(':'));
        if let Some(id) = id {
            found.push(Job {
                id: id.to_string(),
                lines: Vec::new(),
            });
        } else if let Some(job) = found.last_mut() {
            job.lines.push(line.to_string());
        }
    }
    found
}

fn required() -> Vec<String> {
    let checks: Vec<String> = read(".github-guard")
        .lines()
        .filter_map(|l| l.trim().strip_prefix("required = "))
        .map(|v| v.trim_matches('"').to_string())
        .collect();
    assert!(
        !checks.is_empty(),
        ".github-guard declares no required check"
    );
    checks
}

fn bare(condition: &str) -> &str {
    condition
        .strip_prefix("${{")
        .and_then(|c| c.strip_suffix("}}"))
        .unwrap_or(condition)
        .trim()
}

/// Splits at an operator that is outside every parenthesis.
fn split<'a>(condition: &'a str, op: &str) -> Vec<&'a str> {
    let (mut parts, mut depth, mut from) = (Vec::new(), 0, 0);
    for (at, c) in condition.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if depth == 0 && at >= from && condition[at..].starts_with(op) => {
                parts.push(condition[from..at].trim());
                from = at + op.len();
            }
            _ => {}
        }
    }
    parts.push(condition[from..].trim());
    parts
}

/// Evaluates a condition, in a run nobody cancelled.
fn holds(condition: &str, changes: Changes, documentation_only: bool) -> bool {
    let condition = bare(condition);
    let eval = |c: &str| holds(c, changes, documentation_only);
    let any = split(condition, "||");
    if any.len() > 1 {
        return any.into_iter().any(eval);
    }
    let all = split(condition, "&&");
    if all.len() > 1 {
        return all.into_iter().all(eval);
    }
    match condition {
        "cancelled()" => return false,
        "inputs.documentation_only" => return documentation_only,
        _ => {}
    }
    if let Some(inner) = condition
        .strip_prefix('(')
        .and_then(|c| c.strip_suffix(')'))
    {
        return eval(inner);
    }
    if let Some(negated) = condition.strip_prefix('!') {
        return !eval(negated);
    }
    let (left, right, equal) = condition
        .split_once("==")
        .map(|(l, r)| (l, r, true))
        .or_else(|| condition.split_once("!=").map(|(l, r)| (l, r, false)))
        .unwrap_or_else(|| panic!("this test cannot evaluate `{condition}`"));
    let actual = match left.trim() {
        "needs.changes.outputs.code" => changes.code,
        "needs.changes.result" if changes.succeeded => "success",
        "needs.changes.result" => "failure",
        other => panic!("this test does not know `{other}` in `{condition}`"),
    };
    (right.trim().trim_matches('\'') == actual) == equal
}

/// Does a job of ci.yml start? Without a status function in its condition,
/// GitHub skips a job whose `needs` did not succeed.
fn starts(job: &Job, changes: Changes) -> bool {
    let condition = job.key("if");
    let needs_changes = job.key("needs").is_some_and(|n| n.contains("changes"));
    if needs_changes && !changes.succeeded && !condition.is_some_and(|c| c.contains("cancelled()"))
    {
        return false;
    }
    condition.is_none_or(|c| holds(c, changes, false))
}

/// The caller and the called job behind each required `caller / job` check.
fn called_checks() -> Vec<(String, Job, Job)> {
    let checks: Vec<_> = required()
        .into_iter()
        .filter_map(|check| {
            let (caller, called) = check.split_once(" / ")?;
            let caller = jobs(CI)
                .into_iter()
                .find(|j| j.key("name") == Some(caller))
                .unwrap_or_else(|| panic!("no job of ci.yml reports `{check}`"));
            let workflow = caller
                .key("uses")
                .and_then(|u| u.strip_prefix("./"))
                .unwrap_or_else(|| panic!("the job behind `{check}` calls no workflow"))
                .to_string();
            let called = jobs(&workflow)
                .into_iter()
                .find(|j| j.key("name") == Some(called))
                .unwrap_or_else(|| panic!("no job of {workflow} reports `{check}`"));
            Some((check, caller, called))
        })
        .collect();
    assert!(!checks.is_empty(), "no required check is a called job's");
    checks
}

/// Does the called job do its work, once its caller has started?
fn called_runs(caller: &Job, called: &Job, changes: Changes) -> bool {
    let documentation_only = caller
        .passes("documentation_only")
        .is_some_and(|v| holds(v, changes, false));
    called
        .key("if")
        .is_none_or(|c| holds(c, changes, documentation_only))
}

#[test]
fn a_documentation_only_change_reports_every_required_check() {
    let silent: Vec<String> = called_checks()
        .into_iter()
        .filter(|(_, caller, _)| !starts(caller, DOCUMENTATION))
        .map(|(check, _, _)| check)
        .collect();
    assert!(
        silent.is_empty(),
        "a documentation-only change skips the job that calls the workflow, so these \
         required checks are never reported and it can never merge: {silent:#?}"
    );
}

#[test]
fn a_documentation_only_change_skips_the_matrix_itself() {
    for (check, caller, called) in called_checks() {
        assert!(
            !starts(&caller, DOCUMENTATION) || !called_runs(&caller, &called, DOCUMENTATION),
            "`{check}` does its work for a documentation-only change"
        );
    }
}

#[test]
fn only_a_change_known_to_be_documentation_skips_a_required_check() {
    let mut skipped = Vec::new();
    for changes in NOT_DOCUMENTATION {
        for (check, caller, called) in called_checks() {
            if !starts(&caller, changes) || !called_runs(&caller, &called, changes) {
                skipped.push(format!("{check}: {changes:?}"));
            }
        }
        for job in jobs(CI) {
            let is_required = job
                .key("name")
                .is_some_and(|name| required().iter().any(|check| check == name));
            if is_required && !starts(&job, changes) {
                skipped.push(format!("{}: {changes:?}", job.id));
            }
        }
    }
    assert!(
        skipped.is_empty(),
        "GitHub counts a skipped required check as passed, and these are skipped without \
         a successful `changes` job answering `false`: {skipped:#?}"
    );
}

/// release.yml calls the same workflow and passes nothing: it must get the
/// whole matrix.
#[test]
fn a_caller_that_says_nothing_gets_the_whole_matrix() {
    for (check, _, called) in called_checks() {
        assert!(
            called
                .key("if")
                .is_none_or(|c| holds(c, DOCUMENTATION, false)),
            "`{check}` is skipped by default"
        );
    }
    let matrix = read(".github/workflows/matrix.yml");
    if let Some((_, input)) = matrix.split_once("\n      documentation_only:\n") {
        let keys: Vec<&str> = input
            .lines()
            .take_while(|l| l.starts_with("        "))
            .map(str::trim)
            .collect();
        assert!(
            keys.contains(&"type: boolean") && keys.contains(&"default: false"),
            "documentation_only is not a boolean that defaults to false: {keys:#?}"
        );
    }
    assert!(
        !read(".github/workflows/release.yml").contains("documentation_only"),
        "release.yml can skip the matrix"
    );
}
