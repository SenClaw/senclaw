//! `/loop <request>`: the agent works on one request turn after turn, with no
//! question to the person, until its reply says the request is done.
//!
//! The core sets no limit on the number of rounds: the run ends when the agent
//! ends a reply with [`DONE`], when the person presses Stop, or when a turn
//! fails. Like `/cook`, typing it is what starts it: the gateway arms the chat
//! ([`check`]) and only an armed chat's `/loop` turn starts a run ([`start`]),
//! so a schedule or a task sending the same words gets a notice. It does not
//! depend on the spec flow; a folder held by an open spec is refused at the
//! gateway (`commands::dispatch_in`), since no round could change a file there.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use super::cook::Step;

/// The line that ends the run.
pub const DONE: &str = "LOOP: DONE";
/// The line of a round that leaves work for the next one.
pub const CONTINUE: &str = "LOOP: CONTINUE";
pub const NOT_ARMED: &str = "/loop runs only from the person's own message, not from a schedule or a task.";
pub const USAGE: &str = "Usage: /loop <request> — the agent works on it turn after turn until it is done.";
const HEADER: &str = "[Loop — ";

#[derive(Debug, Clone)]
struct Run {
    /// The person's `/loop` message: every round quotes it, so its language is theirs.
    request: String,
    round: usize,
    vietnamese: bool,
}

static ARMED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
static RUNS: LazyLock<Mutex<HashMap<String, Run>>> = LazyLock::new(Default::default);

/// The gateway's check of `/loop <request>`: `None` arms the chat and lets the
/// message go on to the agent; `Some` is the reply when it cannot run.
pub fn check(args: &str, jid: &str) -> Option<String> {
    if args.is_empty() {
        return Some(USAGE.into());
    }
    ARMED.lock().unwrap().insert(jid.to_string());
    None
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

/// The turn the person's `/loop` becomes: round 1.
pub fn start(text: &str, request: &str, jid: &str) -> String {
    if !ARMED.lock().unwrap().remove(jid) {
        return super::commands::notice(text, NOT_ARMED);
    }
    if request.is_empty() {
        return super::commands::notice(text, USAGE);
    }
    let vietnamese = crate::docs::has_vietnamese_diacritics(text);
    RUNS.lock().unwrap().insert(jid.to_string(), Run { request: text.to_string(), round: 1, vietnamese });
    round_prompt(text, 1)
}

/// After a successful turn: the end of the run when `reply` says the request
/// is done, else the next round. There is no round limit.
pub fn next_step(jid: &str, reply: &str) -> Step {
    let Some(mut run) = RUNS.lock().unwrap().get(jid).cloned() else { return Step::Done(None) };
    if says_done(reply) {
        forget(jid);
        return Step::Done(Some(if run.vietnamese {
            format!("🔁 /loop xong sau {} vòng.", run.round)
        } else {
            format!("🔁 /loop finished after {} round(s).", run.round)
        }));
    }
    run.round += 1;
    let note = if run.vietnamese { format!("🔁 /loop — vòng {}", run.round) } else { format!("🔁 /loop — round {}", run.round) };
    let prompt = round_prompt(&run.request, run.round);
    RUNS.lock().unwrap().insert(jid.to_string(), run);
    Step::Turn { note: Some(note), prompt }
}

/// The reply's last marker is [`DONE`]: a reply that quotes both, or says done
/// and then continue, is not the end.
fn says_done(reply: &str) -> bool {
    let lower = reply.to_lowercase();
    let done = lower.rfind(&DONE.to_lowercase());
    let more = lower.rfind(&CONTINUE.to_lowercase());
    match (done, more) {
        (Some(d), Some(c)) => d > c,
        (Some(_), None) => true,
        _ => false,
    }
}

fn round_prompt(text: &str, round: usize) -> String {
    let opening = if round == 1 {
        "The person put this request in a loop: you work on it turn after turn until it is fully done.".to_string()
    } else {
        format!(
            "Round {round} of the loop: your last reply did not end with {DONE}. Look at what is still missing for the \
             request — check the files, run the checks — and carry on from there."
        )
    };
    format!(
        "{HEADER}ROUND {round}] The person put a request in a loop. Their message, verbatim:\n<request>\n{}\n</request>\n\
         {opening}\n\
         Rules for every round:\n\
         - Nobody answers questions during the loop. Never ask the person anything; where a choice is open, pick the \
         simplest option that meets the request and say what you chose.\n\
         - Do real work in this turn: read, change, run, check.\n\
         - End your reply with one line, exactly `{DONE}` when everything the request asks for is done and checked (tests \
         or a run, when there is something to run), else a line saying what is left and then exactly `{CONTINUE}`.\n\
         - Never write `{DONE}` for a part, a plan or a promise.\n\
         Reply in the person's language.",
        text.trim()
    )
}

/// A turn this module wrote. It asks nobody, so the loop's "act, don't ask"
/// send-back applies to it.
pub fn is_loop(prompt: &str) -> bool {
    prompt.starts_with(HEADER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateway_arms_only_a_loop_with_a_request() {
        let jid = "loop-test:gateway";
        assert_eq!(check("", jid).as_deref(), Some(USAGE));
        assert!(start("/loop", "", jid).contains(NOT_ARMED));
        assert!(check("fix the tests", jid).is_none());
        let prompt = start("/loop fix the tests", "fix the tests", jid);
        assert!(is_loop(&prompt) && prompt.contains("ROUND 1") && prompt.contains("<request>\n/loop fix the tests\n</request>"));
        assert!(super::super::commands::is_rewritten(&prompt));
        assert_eq!(super::super::commands::request_of(&prompt), "/loop fix the tests");
        assert!(is_running(jid));
        forget(jid);
        assert!(!is_running(jid));
    }

    #[test]
    fn a_loop_nobody_typed_starts_nothing() {
        let jid = "loop-test:unarmed";
        let prompt = start("/loop x", "x", jid);
        assert!(prompt.contains("[Spec flow — NOTICE]") && prompt.contains(NOT_ARMED), "{prompt}");
        assert!(!is_running(jid));
    }

    #[test]
    fn rounds_go_on_until_the_reply_says_done_with_no_limit() {
        let jid = "loop-test:rounds";
        check("làm cho test chạy qua", jid);
        start("/loop làm cho test chạy qua", "làm cho test chạy qua", jid);
        for round in 2..=40 {
            let Step::Turn { note, prompt } = next_step(jid, "Đã sửa một phần.\nCòn: test_b.\nLOOP: CONTINUE") else {
                panic!("the loop stopped at round {round}")
            };
            assert_eq!(note.as_deref(), Some(format!("🔁 /loop — vòng {round}").as_str()));
            assert!(prompt.contains(&format!("ROUND {round}]")) && prompt.contains("did not end with LOOP: DONE"));
            assert!(prompt.contains("/loop làm cho test chạy qua"));
        }
        // A reply with no marker at all is not the end either.
        assert!(matches!(next_step(jid, "Tôi đã đọc file."), Step::Turn { .. }));
        assert_eq!(next_step(jid, "Xong hết, 5 test qua.\n**LOOP: DONE**"), Step::Done(Some("🔁 /loop xong sau 41 vòng.".into())));
        assert!(!is_running(jid));
        assert_eq!(next_step(jid, "LOOP: DONE"), Step::Done(None));
    }

    #[test]
    fn only_the_last_marker_counts() {
        assert!(says_done("all done\nLOOP: DONE"));
        assert!(says_done("loop: done"));
        assert!(!says_done("I will write LOOP: DONE once it passes.\nLOOP: CONTINUE"));
        assert!(!says_done("almost"));
        assert!(says_done("Earlier: LOOP: CONTINUE. Now everything passes.\nLOOP: DONE"));
    }
}
