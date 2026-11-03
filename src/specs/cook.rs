//! `/cook`: one message from the person runs the whole spec flow to code —
//! write the spec, review it, fix what the review finds, approve it, build it —
//! with no question to the person.
//!
//! Typing `/cook` is the approval. The gateway checks the command and arms the
//! chat ([`arm`]); only an armed chat's `/cook` turn starts a run ([`start`]),
//! so a schedule, a DAG or a tool that sends the same words gets a notice. The
//! pool then asks [`next_step`] after every successful turn of a running chat:
//! the daemon reviews and approves, the agent writes, fixes and builds.
//!
//! `/spec <request>` is the same run up to the approval ([`Goal::Spec`]): the
//! spec is written, reviewed and fixed with no question, then left for the
//! person to `/approve` (or `/cook`, which takes it on from there).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use super::commands::{self, header, notice, open_spec, resolve_open, save_report, try_approve, NO_FOLDER};
use super::review::{self, LensModel};
use super::{has_detailed_plan, stage_of, task_counts, SpecStore, Stage, DESIGNS_DIR};

/// Reviews before the spec is approved anyway (recorded as forced).
pub const MAX_REVIEWS: usize = 3;
/// Turns spent getting a spec with a `## Detailed Implementation Plan`.
const MAX_WRITES: usize = 2;

pub const NOT_ARMED: &str = "/cook runs only from the person's own message, not from a schedule or a task.";
pub const NOT_ARMED_SPEC: &str = "/spec <request> runs only from the person's own message, not from a schedule or a task.";
const USAGE: &str = "Usage: /cook <idea> — write the spec, review, approve and build it with no questions · /cook alone takes the open spec to code.";

/// Where a run ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Goal {
    /// `/cook`: approve the spec and build it.
    Build,
    /// `/spec <request>`: stop once the spec has been reviewed; the person approves.
    Spec,
}

impl Goal {
    fn command(self) -> &'static str {
        match self {
            Goal::Build => "/cook",
            Goal::Spec => "/spec",
        }
    }

    fn mark(self) -> &'static str {
        match self {
            Goal::Build => "🍳",
            Goal::Spec => "📝",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// The agent is writing the spec (or the plan it lacked).
    Writing,
    /// The agent is acting on a review.
    Fixing,
    /// The spec is approved; the agent is building it.
    Building,
}

#[derive(Debug, Clone)]
struct Run {
    root: PathBuf,
    rel: String,
    phase: Phase,
    reviews: usize,
    writes: usize,
    vietnamese: bool,
    /// The person's `/cook` message: every later turn quotes it, so its language is theirs.
    request: String,
    goal: Goal,
}

static ARMED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
static RUNS: LazyLock<Mutex<HashMap<String, Run>>> = LazyLock::new(Default::default);

/// The person's `/cook` passed the gateway: the next `/cook` turn of this chat may start a run.
pub fn arm(jid: &str) {
    ARMED.lock().unwrap().insert(jid.to_string());
}

fn take_armed(jid: &str) -> bool {
    ARMED.lock().unwrap().remove(jid)
}

/// A run is going on in this chat: the pool asks [`next_step`] after its turn.
pub fn is_running(jid: &str) -> bool {
    RUNS.lock().unwrap().contains_key(jid)
}

/// Ends the chat's run: a stop, a failed turn, a reset. Safe to call when none runs.
pub fn forget(jid: &str) {
    ARMED.lock().unwrap().remove(jid);
    RUNS.lock().unwrap().remove(jid);
}

fn set(jid: &str, run: Run) {
    RUNS.lock().unwrap().insert(jid.to_string(), run);
}

/// The gateway's check of `/cook [idea]` and `/spec <request>`: `None` arms
/// the chat and lets the message go on to the agent; `Some` is the reply when
/// it cannot run.
pub fn check(args: &str, jid: &str, dir: Option<PathBuf>, store: &SpecStore, goal: Goal) -> Option<String> {
    let Some(dir) = dir else { return Some(NO_FOLDER.into()) };
    let open = store.find_root(&dir).filter(|(root, state)| !state.active.is_empty() && root.join(&state.active).exists());
    match (args.is_empty(), open) {
        (false, Some((_, state))) => {
            return Some(match goal {
                Goal::Build => format!(
                    "{} is still open. Run /cook alone to take it to code, or close it with /spec done.",
                    state.active
                ),
                Goal::Spec => format!(
                    "{} is still open. /spec shows it, /cook takes it to code, /spec done closes it.",
                    state.active
                ),
            })
        }
        (true, None) => return Some(USAGE.into()),
        _ => {}
    }
    arm(jid);
    None
}

/// What the pool does after a successful turn of a running chat.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// Say `note` (when there is one), then run `prompt` as the chat's next turn.
    Turn { note: Option<String>, prompt: String },
    /// The run is over; say `note` when there is one.
    Done(Option<String>),
}

/// The turn the person's `/cook` becomes. With an idea it opens a new spec;
/// alone it takes the open one from wherever it stands (a review may run first).
/// `/spec <request>` always opens a new spec.
pub async fn start(
    text: &str,
    idea: &str,
    jid: &str,
    dir: Option<PathBuf>,
    store: &SpecStore,
    model: &dyn LensModel,
    goal: Goal,
) -> String {
    if !take_armed(jid) {
        return notice(text, if goal == Goal::Spec { NOT_ARMED_SPEC } else { NOT_ARMED });
    }
    let Some(dir) = dir else { return notice(text, NO_FOLDER) };
    let vietnamese = crate::docs::has_vietnamese_diacritics(text);
    let today = chrono::Local::now();
    if !idea.is_empty() {
        let found = store.find_root(&dir);
        if let Some((root, state)) = &found {
            if !state.active.is_empty() && root.join(&state.active).exists() {
                return notice(text, &commands::busy(&state.active));
            }
        }
        let root = found.map(|(r, _)| r).unwrap_or(dir);
        let rel = super::slug_for(idea, &today.format("%y%m%d").to_string(), &root);
        let title: String = idea.chars().take(80).collect();
        if let Err(e) = store.update(&root, |s| open_spec(s, &rel, &title)) {
            return notice(text, &format!("The spec could not be opened: {e}"));
        }
        let commands = crate::repo_map::commands::render(&root);
        set(jid, Run { root, rel: rel.clone(), phase: Phase::Writing, reviews: 0, writes: 1, vietnamese, request: text.to_string(), goal });
        return write_prompt(text, &rel, &today.format("%Y-%m-%d").to_string(), commands.as_deref(), goal);
    }
    if goal == Goal::Spec {
        return notice(text, "/spec needs a request: /spec <what you want built>.");
    }
    let (root, rel) = match resolve_open(store, &dir, None) {
        Ok(found) => found,
        Err(reply) => return notice(text, &reply),
    };
    let spec = std::fs::read_to_string(root.join(&rel)).unwrap_or_default();
    let entry = store.load(&root).and_then(|s| s.specs.get(&rel).cloned());
    let run = Run { root, rel, phase: Phase::Writing, reviews: 0, writes: 0, vietnamese, request: text.to_string(), goal };
    let stage = stage_of(Some(&spec), entry.as_ref()).0;
    if stage == Stage::Approved {
        set(jid, Run { phase: Phase::Building, ..run.clone() });
        return build_prompt(text, &run.rel, None);
    }
    if stage == Stage::Reviewed {
        // Reviewed in this very version with nothing blocking (a `/spec` run, a
        // `/review`): reviewing it again would only repeat the verdict.
        return match try_approve(store, &run.root, "cook", false) {
            Ok(approved) => {
                tracing::info!("[specs] /cook {jid}: {approved}");
                let note = if vietnamese {
                    "🍳 Đã duyệt (review của bản này không còn blocker) — bắt đầu viết code."
                } else {
                    "🍳 Approved (this version's review has no blocker) — building now."
                };
                set(jid, Run { phase: Phase::Building, ..run.clone() });
                format!("{}\nBegin your reply with this line, as it is:\n{note}", build_prompt(text, &run.rel, None))
            }
            Err(why) => notice(text, &why),
        };
    }
    set(jid, run);
    match after_spec(jid, store, model).await {
        Step::Turn { note, prompt } => match note {
            // The person sees what the daemon did before this first turn as part of it.
            Some(note) => format!("{prompt}\nBegin your reply with this line, as it is:\n{note}"),
            None => prompt,
        },
        Step::Done(note) => notice(text, note.as_deref().unwrap_or("the run could not continue")),
    }
}

/// After a successful turn: review, fix, approve, build — or the end of the run.
pub async fn next_step(jid: &str, store: &SpecStore, model: &dyn LensModel) -> Step {
    let Some(run) = RUNS.lock().unwrap().get(jid).cloned() else { return Step::Done(None) };
    match run.phase {
        Phase::Writing | Phase::Fixing => after_spec(jid, store, model).await,
        Phase::Building => {
            forget(jid);
            let (done, total) =
                std::fs::read_to_string(run.root.join(&run.rel)).map(|t| task_counts(&t)).unwrap_or((0, 0));
            Step::Done(Some(if run.vietnamese {
                format!("🍳 /cook xong: {} · task đã tick {done}/{total}.", run.rel)
            } else {
                format!("🍳 /cook finished: {} · tasks ticked {done}/{total}.", run.rel)
            }))
        }
    }
}

/// The spec was just written or fixed: get it complete, then review it until it
/// can be approved (or the reviews run out), then hand it to the builder.
async fn after_spec(jid: &str, store: &SpecStore, model: &dyn LensModel) -> Step {
    let Some(mut run) = RUNS.lock().unwrap().get(jid).cloned() else { return Step::Done(None) };
    let request = run.request.clone();
    let text = request.as_str();
    let say = |vi: String, en: String| if run.vietnamese { vi } else { en };
    let (cmd, mark) = (run.goal.command(), run.goal.mark());
    loop {
        let spec = std::fs::read_to_string(run.root.join(&run.rel)).unwrap_or_default();
        if !has_detailed_plan(&spec) {
            if run.writes >= MAX_WRITES {
                forget(jid);
                return Step::Done(Some(say(
                    format!("{mark} {cmd} dừng: {} vẫn chưa có \"## Detailed Implementation Plan\" sau {} lần viết. Viết tiếp bằng /draft, hoặc /cook lại.", run.rel, run.writes),
                    format!("{mark} {cmd} stopped: {} still has no \"## Detailed Implementation Plan\" after {} tries. Continue with /draft, or /cook again.", run.rel, run.writes),
                )));
            }
            run.writes += 1;
            run.phase = Phase::Writing;
            set(jid, run.clone());
            let commands = crate::repo_map::commands::render(&run.root);
            return Step::Turn { note: None, prompt: complete_prompt(text, &run.rel, commands.as_deref(), run.goal) };
        }
        run.reviews += 1;
        let result = review::run(&run.root, &run.rel, &spec, model).await;
        if !is_running(jid) {
            // Stopped while the reviewers read: nothing is recorded or approved.
            return Step::Done(None);
        }
        let report = save_report(store, &run.root, &run.rel, &result);
        let summary = result.summary(&report);
        if let Err(e) = store.update(&run.root, |s| s.specs.entry(run.rel.clone()).or_default().review = Some(summary.clone())) {
            forget(jid);
            return Step::Done(Some(say(
                format!("{mark} {cmd} dừng: không ghi được kết quả review {} ({e}).", run.rel),
                format!("{mark} {cmd} stopped: the review of {} could not be recorded ({e}).", run.rel),
            )));
        }
        let mut note = say(
            format!(
                "{mark} {cmd} — review {}/{MAX_REVIEWS}: {} blocker, {} major, {} nit{}",
                run.reviews, summary.blocker, summary.major, summary.nit,
                if summary.complete { "" } else { " (chưa đủ 4 người duyệt)" }
            ),
            format!(
                "{mark} {cmd} — review {}/{MAX_REVIEWS}: {} blocker, {} major, {} nit{}",
                run.reviews, summary.blocker, summary.major, summary.nit,
                if summary.complete { "" } else { " (incomplete)" }
            ),
        );
        let last = run.reviews >= MAX_REVIEWS;
        if run.goal == Goal::Spec && (summary.clears_approval() || last) {
            // The person approves: the run stops with the review that decides it.
            forget(jid);
            note.push('\n');
            note.push_str(&if summary.clears_approval() {
                say(
                    format!("📝 /spec xong: {} đã qua review — /approve để duyệt, /cook để duyệt và viết code luôn.", run.rel),
                    format!("📝 /spec ready: {} passed its review — /approve approves it, /cook approves and builds it.", run.rel),
                )
            } else {
                say(
                    format!(
                        "📝 /spec dừng sau {MAX_REVIEWS} lần review: {} còn {} blocker — sửa rồi /review, hoặc /approve force, hoặc /cook để duyệt bắt buộc và viết code.",
                        run.rel, summary.blocker
                    ),
                    format!(
                        "📝 /spec stopped after {MAX_REVIEWS} reviews: {} still has {} blocker — fix it and /review, or /approve force, or /cook to approve by force and build.",
                        run.rel, summary.blocker
                    ),
                )
            });
            return Step::Done(Some(note));
        }
        if summary.clears_approval() || last {
            let force = !summary.clears_approval();
            match try_approve(store, &run.root, "cook", force) {
                Ok(approved) => {
                    note.push('\n');
                    note.push_str(&if force {
                        say(
                            format!("🍳 Đã duyệt bắt buộc sau {MAX_REVIEWS} lần review (còn {} blocker) — bắt đầu viết code.", summary.blocker),
                            format!("🍳 Approved by force after {MAX_REVIEWS} reviews ({} blocker left) — building now.", summary.blocker),
                        )
                    } else {
                        say("🍳 Đã duyệt — bắt đầu viết code.".into(), "🍳 Approved — building now.".into())
                    });
                    tracing::info!("[specs] /cook {jid}: {approved}");
                    run.phase = Phase::Building;
                    set(jid, run.clone());
                    let forced = force.then_some((run.reviews, summary.blocker));
                    return Step::Turn { note: Some(note), prompt: build_prompt(text, &run.rel, forced) };
                }
                Err(why) => {
                    forget(jid);
                    note.push('\n');
                    note.push_str(&format!("{mark} {cmd}: {why}"));
                    return Step::Done(Some(note));
                }
            }
        }
        if summary.blocker == 0 {
            // Nothing to fix, only a reviewer that could not be read: review again.
            set(jid, run.clone());
            continue;
        }
        run.phase = Phase::Fixing;
        set(jid, run.clone());
        return Step::Turn { note: Some(note), prompt: fix_prompt(text, &run.rel, &result, run.reviews, run.goal) };
    }
}

const NO_QUESTIONS: &str = "The person asked for a run with no questions: you write the spec, the daemon reviews and \
     approves it, then you build it. Never ask the person anything and never tell them to run a spec command; where a \
     choice is open, pick the simplest option that meets the request and write the decision down.\n";
const NO_QUESTIONS_SPEC: &str = "The person asked for a spec with no questions: you write it, the daemon reviews it, you \
     fix what the review finds; the person approves it afterwards. Code is not part of this run. Never ask the person \
     anything and never tell them to run a spec command; where a choice is open, pick the simplest option that meets \
     the request and write the decision down.\n";

fn no_questions(goal: Goal) -> &'static str {
    match goal {
        Goal::Build => NO_QUESTIONS,
        Goal::Spec => NO_QUESTIONS_SPEC,
    }
}

fn spec_rules(rel: &str) -> String {
    format!(
        "- Source files stay locked until the spec is approved; only files in {DESIGNS_DIR}/ may change. Read the code \
         the request touches first.\n\
         - Every target file is a line `#### N. `path` (Create|Modify|Delete)` followed by what changes in it.\n\
         - Under ### Tasks, one line per task: `- [ ] T1 <what to do, in which file>` — a list line, never a heading.\n\
         - Under ## Critical User Journeys, each journey as Given / When / Then. ## Review Log stays the last section.\n\
         - Commands in the Verification Plan come from the project's commands; no real code, only signatures and schemas.\n\
         - Decisions you made go under ## Alternatives Considered; ## Open Questions holds one line: `- None`.\n\
         - Write all of {rel}, the Detailed Implementation Plan included, in this turn, then stop with a two-line summary.\n"
    )
}

fn template(date: &str) -> String {
    format!(
        "Template — use exactly these lines as the headings, nothing added to them:\n\
         # <title>\n*   **Status:** Draft\n*   **Date:** {date}\n## Overview\n## The Problem\n## Goals\n## Non-Goals\n\
         ## Open Questions\n## Critical User Journeys\n## Technical Plan\n\
         ## Alternatives Considered\n## Risks\n## Detailed Implementation Plan\n### Target Files\n\
         ### Tasks\n### Verification Plan\n## Review Log\n"
    )
}

pub fn write_prompt(text: &str, rel: &str, date: &str, commands: Option<&str>, goal: Goal) -> String {
    let commands = commands.map(|c| format!("{}\n", c.trim())).unwrap_or_default();
    format!(
        "{}{}Spec file for this request: {rel} (not written yet).\n{commands}Rules for this step:\n{}{}\
         Reply in the person's language.",
        header("COOK SPEC", text),
        no_questions(goal),
        spec_rules(rel),
        template(date)
    )
}

fn complete_prompt(text: &str, rel: &str, commands: Option<&str>, goal: Goal) -> String {
    let commands = commands.map(|c| format!("{}\n", c.trim())).unwrap_or_default();
    format!(
        "{}{}Spec file: {rel}. It has no \"## Detailed Implementation Plan\" yet: read it and turn it into \
         the full spec with the template below, keeping what it already says.\n{commands}Rules for this step:\n{}{}\
         Reply in the person's language.",
        header("COOK DRAFT", text),
        no_questions(goal),
        spec_rules(rel),
        template("<today>")
    )
}

fn fix_prompt(text: &str, rel: &str, result: &review::Review, round: usize, goal: Goal) -> String {
    format!(
        "{}{}Four reviewers who never saw this conversation read {rel} (version {}, review {round} of \
         {MAX_REVIEWS}): Cảnh = zoom out, Kiểm = can it be built from this and does it match the code, Hiểu = a \
         newcomer's reading, Phản biện = critic.\n\
         Findings:\n{}\n\
         Rules for this step:\n\
         - Code stays locked: do not touch any file but {rel}. Your next tool call is Edit or Write on {rel}.\n\
         - For each BLOCKER and MAJOR: FIX it in the spec, or CONTEST it with evidence a reviewer could read in the spec \
         or the code (never for a Hiểu finding). Nothing is escalated: where the person would choose, choose yourself \
         and write the choice into the spec.\n\
         - NIT: fix it if trivial, else DECLINE.\n\
         - One line per decision under ## Review Log, and keep that section the last one in the file.\n\
         - Then stop with the counts and what you changed; the daemon reviews the new version next.\n\
         Reply in the person's language.",
        header("COOK FIX", text),
        no_questions(goal),
        &result.hash[..8.min(result.hash.len())],
        result.findings_for_prompt()
    )
}

/// `forced`: (reviews run, blockers left) when the spec was approved without a clean review.
fn build_prompt(text: &str, rel: &str, forced: Option<(usize, usize)>) -> String {
    let forced = forced
        .map(|(reviews, blockers)| {
            format!(
                " It was approved after {reviews} reviews with {blockers} blocker(s) still open: where the spec is \
                 wrong or missing, do what the request needs and say so."
            )
        })
        .unwrap_or_default();
    format!(
        "{}{rel} is approved.{forced} Build it now, with no question to the person:\n\
         - Read the whole spec first.\n\
         - Do the ### Tasks in order and tick each `- [ ]` to `- [x]` in {rel} when it is done. Change nothing else in \
         the spec: an edit to its design text locks the code again.\n\
         - Run the commands of its Verification Plan (else the project's tests) and fix what fails.\n\
         - Where the spec is silent, choose yourself and keep going; list those choices in your final answer.\n\
         - End with what was built, the test results, and any task left unticked.\n\
         Reply in the person's language.",
        header("COOK BUILD", text)
    )
}

/// A turn this module wrote. Such a turn does not ask the person anything, so
/// the loop's "act, don't ask" send-back applies to it.
pub fn is_cook(prompt: &str) -> bool {
    prompt.starts_with("[Spec flow — COOK")
}

#[cfg(test)]
pub(super) fn is_armed_for_test(jid: &str) -> bool {
    ARMED.lock().unwrap().contains(jid)
}

#[cfg(test)]
fn root_of(jid: &str) -> Option<PathBuf> {
    RUNS.lock().unwrap().get(jid).map(|r| r.root.clone())
}

#[cfg(test)]
fn phase_of(jid: &str) -> Option<Phase> {
    RUNS.lock().unwrap().get(jid).map(|r| r.phase)
}

#[cfg(test)]
mod tests {
    use super::super::{normalize_path, DETAILED_HEADING};
    use super::*;

    struct Env {
        _store_dir: tempfile::TempDir,
        _repo: tempfile::TempDir,
        store: SpecStore,
        root: PathBuf,
    }

    fn env() -> Env {
        let store_dir = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let root = normalize_path(repo.path());
        std::fs::create_dir_all(root.join(DESIGNS_DIR)).unwrap();
        Env { store: SpecStore::at(store_dir.path()), _store_dir: store_dir, _repo: repo, root }
    }

    /// Every lens answers with the next reply of its queue, else `NONE`.
    struct Lenses(Mutex<Vec<String>>);

    #[async_trait::async_trait]
    impl LensModel for Lenses {
        async fn ask(&self, _s: &str, _u: &str) -> Result<(String, bool), String> {
            let mut q = self.0.lock().unwrap();
            Ok((if q.is_empty() { "NONE".into() } else { q.remove(0) }, false))
        }
    }

    fn clean() -> Lenses {
        Lenses(Mutex::new(Vec::new()))
    }

    fn full_spec() -> String {
        format!(
            "# S\n## Goals\n* g\n## Open Questions\n- None\n{DETAILED_HEADING}\n### Target Files\n#### 1. `a.py` (Create)\n\
             ### Tasks\n- [ ] T1 write a.py\n### Verification Plan\n* python3 -m unittest\n## Review Log\n"
        )
    }

    #[test]
    fn the_gateway_arms_only_a_command_that_can_run() {
        let e = env();
        let jid = "cook-test:gateway";
        assert_eq!(check("x", jid, None, &e.store, Goal::Build).as_deref(), Some(NO_FOLDER));
        assert!(check("", jid, Some(e.root.clone()), &e.store, Goal::Build).unwrap().starts_with("Usage: /cook"));
        assert!(!take_armed(jid));
        assert!(check("add webhooks", jid, Some(e.root.clone()), &e.store, Goal::Build).is_none());
        assert!(take_armed(jid));
        // An open, written spec: a new idea waits; /cook alone takes it.
        let rel = "docs/designs/s.md";
        std::fs::write(e.root.join(rel), full_spec()).unwrap();
        e.store.update(&e.root, |s| open_spec(s, rel, "S")).unwrap();
        assert!(check("other", jid, Some(e.root.clone()), &e.store, Goal::Build).unwrap().contains("Run /cook alone"));
        assert!(check("", jid, Some(e.root.clone()), &e.store, Goal::Build).is_none());
        forget(jid);
    }

    #[tokio::test]
    async fn a_cook_nobody_typed_starts_nothing() {
        let e = env();
        let jid = "cook-test:unarmed";
        let prompt = start("/cook add webhooks", "add webhooks", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Build).await;
        assert!(prompt.contains("[Spec flow — NOTICE]") && prompt.contains(NOT_ARMED), "{prompt}");
        assert!(!is_running(jid) && e.store.find_root(&e.root).is_none());
    }

    #[tokio::test]
    async fn an_idea_goes_from_spec_to_review_to_approval_to_build() {
        let e = env();
        let jid = "cook-test:happy";
        arm(jid);
        let prompt = start("/cook Thêm webhook", "Thêm webhook", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Build).await;
        assert!(prompt.starts_with("[Spec flow — COOK SPEC]") && is_cook(&prompt), "{prompt}");
        assert!(prompt.contains("Never ask the person anything") && prompt.contains("<request>\n/cook Thêm webhook"));
        let rel = e.store.load(&e.root).unwrap().active;
        assert!(rel.starts_with("docs/designs/") && prompt.contains(&rel));
        assert_eq!(phase_of(jid), Some(Phase::Writing));
        // The agent wrote the spec; the daemon reviews it (clean) and approves it.
        std::fs::write(e.root.join(&rel), full_spec()).unwrap();
        let Step::Turn { note, prompt } = next_step(jid, &e.store, &clean()).await else { panic!("no build turn") };
        let note = note.unwrap();
        assert!(note.contains("review 1/3: 0 blocker") && note.contains("Đã duyệt"), "{note}");
        assert!(prompt.starts_with("[Spec flow — COOK BUILD]") && prompt.contains("tick each"), "{prompt}");
        let approval = e.store.load(&e.root).unwrap().specs[&rel].approval.clone().unwrap();
        assert_eq!(approval.via, "cook");
        assert!(!approval.forced);
        assert_eq!(phase_of(jid), Some(Phase::Building));
        // The build turn ended: the run is over and says how far the tasks got.
        let done = next_step(jid, &e.store, &clean()).await;
        assert_eq!(done, Step::Done(Some(format!("🍳 /cook xong: {rel} · task đã tick 0/1."))));
        assert!(!is_running(jid));
    }

    #[tokio::test]
    async fn blockers_send_the_agent_back_and_the_last_review_forces_the_approval() {
        let e = env();
        let jid = "cook-test:blockers";
        arm(jid);
        start("/cook add a thing", "add a thing", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Build).await;
        let rel = e.store.load(&e.root).unwrap().active;
        std::fs::write(e.root.join(&rel), full_spec()).unwrap();
        let blocker = || "BLOCKER: ## Goals :: goal is vague :: say what it does".to_string();
        for round in 1..MAX_REVIEWS {
            let lenses = Lenses(Mutex::new(vec![blocker()]));
            let Step::Turn { note, prompt } = next_step(jid, &e.store, &lenses).await else { panic!("no fix turn") };
            assert!(note.unwrap().contains(&format!("review {round}/3: 1 blocker")));
            assert!(prompt.starts_with("[Spec flow — COOK FIX]") && prompt.contains("Nothing is escalated"), "{prompt}");
            assert_eq!(phase_of(jid), Some(Phase::Fixing));
            assert!(e.store.load(&e.root).unwrap().specs[&rel].approval.is_none());
        }
        let lenses = Lenses(Mutex::new(vec![blocker()]));
        let Step::Turn { note, prompt } = next_step(jid, &e.store, &lenses).await else { panic!("no build turn") };
        assert!(note.unwrap().contains("Approved by force after 3 reviews (1 blocker left)"));
        assert!(prompt.contains("approved after 3 reviews with 1 blocker(s) still open"), "{prompt}");
        let approval = e.store.load(&e.root).unwrap().specs[&rel].approval.clone().unwrap();
        assert!(approval.forced && approval.via == "cook");
        forget(jid);
    }

    #[tokio::test]
    async fn a_spec_without_its_plan_gets_one_more_turn_then_the_run_stops() {
        let e = env();
        let jid = "cook-test:noplan";
        arm(jid);
        start("/cook x", "x", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Build).await;
        let rel = e.store.load(&e.root).unwrap().active;
        std::fs::write(e.root.join(&rel), "# S\n## Goals\n* g\n").unwrap();
        let Step::Turn { note: None, prompt } = next_step(jid, &e.store, &clean()).await else { panic!("no draft turn") };
        assert!(prompt.starts_with("[Spec flow — COOK DRAFT]"), "{prompt}");
        let Step::Done(Some(note)) = next_step(jid, &e.store, &clean()).await else { panic!("did not stop") };
        assert!(note.contains("still has no \"## Detailed Implementation Plan\" after 2 tries"), "{note}");
        assert!(!is_running(jid));
    }

    #[tokio::test]
    async fn cook_alone_reviews_the_open_spec_before_its_first_turn() {
        let e = env();
        let jid = "cook-test:open";
        let rel = "docs/designs/s.md";
        std::fs::write(e.root.join(rel), full_spec()).unwrap();
        e.store.update(&e.root, |s| open_spec(s, rel, "S")).unwrap();
        assert!(check("", jid, Some(e.root.clone()), &e.store, Goal::Build).is_none());
        let prompt = start("/cook", "", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Build).await;
        assert!(prompt.starts_with("[Spec flow — COOK BUILD]"), "{prompt}");
        assert!(prompt.contains("Begin your reply with this line") && prompt.contains("Approved — building now."));
        assert_eq!(root_of(jid), Some(e.root.clone()));
        // Already approved: straight to the build.
        forget(jid);
        arm(jid);
        let prompt = start("/cook", "", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Build).await;
        assert!(prompt.starts_with("[Spec flow — COOK BUILD]") && !prompt.contains("Begin your reply"), "{prompt}");
        forget(jid);
    }

    #[tokio::test]
    async fn spec_writes_and_reviews_then_stops_before_the_approval() {
        let e = env();
        let jid = "cook-test:spec-only";
        assert!(check("add webhooks", jid, Some(e.root.clone()), &e.store, Goal::Spec).is_none());
        let prompt = start("/spec add webhooks", "add webhooks", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Spec).await;
        assert!(prompt.starts_with("[Spec flow — COOK SPEC]") && is_cook(&prompt), "{prompt}");
        assert!(prompt.contains("Code is not part of this run") && !prompt.contains("then you build it"), "{prompt}");
        let rel = e.store.load(&e.root).unwrap().active;
        std::fs::write(e.root.join(&rel), full_spec()).unwrap();
        // A blocker sends the agent back to fix the spec, with the spec-only rules.
        let lenses = Lenses(Mutex::new(vec!["BLOCKER: ## Goals :: goal is vague :: say what it does".into()]));
        let Step::Turn { note, prompt } = next_step(jid, &e.store, &lenses).await else { panic!("no fix turn") };
        assert!(note.unwrap().starts_with("📝 /spec — review 1/3: 1 blocker"));
        assert!(prompt.starts_with("[Spec flow — COOK FIX]") && prompt.contains("Code is not part of this run"), "{prompt}");
        // Clean: the run ends, the person approves.
        let Step::Done(Some(note)) = next_step(jid, &e.store, &clean()).await else { panic!("did not stop") };
        assert!(note.contains("review 2/3: 0 blocker") && note.contains("📝 /spec ready") && note.contains("/approve"), "{note}");
        assert!(!is_running(jid));
        assert!(e.store.load(&e.root).unwrap().specs[&rel].approval.is_none());
    }

    #[tokio::test]
    async fn spec_that_keeps_its_blockers_stops_after_the_last_review_unapproved() {
        let e = env();
        let jid = "cook-test:spec-blockers";
        arm(jid);
        start("/spec thêm webhook", "thêm webhook", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Spec).await;
        let rel = e.store.load(&e.root).unwrap().active;
        std::fs::write(e.root.join(&rel), full_spec()).unwrap();
        let blocker = || Lenses(Mutex::new(vec!["BLOCKER: ## Goals :: goal is vague :: say what it does".into()]));
        for _ in 1..MAX_REVIEWS {
            assert!(matches!(next_step(jid, &e.store, &blocker()).await, Step::Turn { .. }));
        }
        let Step::Done(Some(note)) = next_step(jid, &e.store, &blocker()).await else { panic!("did not stop") };
        assert!(note.contains("📝 /spec dừng sau 3 lần review") && note.contains("còn 1 blocker"), "{note}");
        assert!(e.store.load(&e.root).unwrap().specs[&rel].approval.is_none());
        // `/spec` with no request is the status command, never a run.
        arm(jid);
        let prompt = start("/spec", "", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Spec).await;
        assert!(prompt.contains("[Spec flow — NOTICE]"), "{prompt}");
        forget(jid);
    }

    #[tokio::test]
    async fn cook_alone_after_a_clean_review_builds_without_reviewing_again() {
        let e = env();
        let jid = "cook-test:after-spec";
        arm(jid);
        start("/spec x", "x", jid, Some(e.root.clone()), &e.store, &clean(), Goal::Spec).await;
        let rel = e.store.load(&e.root).unwrap().active;
        std::fs::write(e.root.join(&rel), full_spec()).unwrap();
        assert!(matches!(next_step(jid, &e.store, &clean()).await, Step::Done(Some(_))));
        // Any lens call now would panic: none may run.
        struct NoLens;
        #[async_trait::async_trait]
        impl LensModel for NoLens {
            async fn ask(&self, _s: &str, _u: &str) -> Result<(String, bool), String> {
                panic!("the spec was reviewed again")
            }
        }
        arm(jid);
        let prompt = start("/cook", "", jid, Some(e.root.clone()), &e.store, &NoLens, Goal::Build).await;
        assert!(prompt.starts_with("[Spec flow — COOK BUILD]") && prompt.contains("this version's review has no blocker"), "{prompt}");
        let approval = e.store.load(&e.root).unwrap().specs[&rel].approval.clone().unwrap();
        assert!(approval.via == "cook" && !approval.forced);
        assert_eq!(phase_of(jid), Some(Phase::Building));
        forget(jid);
    }

    #[test]
    fn cook_templates_keep_hints_out_of_heading_lines() {
        let w = write_prompt("/cook x", "docs/designs/x.md", "2026-11-03", None, Goal::Build);
        for line in w.lines().filter(|l| l.starts_with("##")) {
            assert!(!line.contains('(') && !line.contains("- [ ]"), "hint inside a heading: {line}");
        }
        assert!(w.contains("### Tasks\n") && !w.contains("ask the person ONE question"));
    }
}
