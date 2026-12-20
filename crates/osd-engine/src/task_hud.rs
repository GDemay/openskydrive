//! What the task pill on the screen and the menu show of the running task: one short line
//! (goal, step or round, active time, how to stop it) and how far the plan has come.
//!
//! Pure: the app draws it and passes the time in.

use crate::task::{PauseReason, Task, TaskState};
use crate::task_desk::TaskDesk;
use std::time::Duration;

/// The most characters of the goal shown.
const MAX_GOAL_CHARS: usize = 40;

/// What is shown of an open task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hud {
    /// The line in the pill and in the menu.
    pub line: String,
    /// Steps settled and steps planned, for the arc around the cursor; `None` without steps.
    pub progress: Option<(u32, u32)>,
}

/// What to show at `now`, or `None` when no task is open.
pub fn hud(desk: &TaskDesk, now: Duration) -> Option<Hud> {
    let task = desk.task().filter(|task| task.is_open())?;
    let (done, total) = task.progress();
    let progress = (total > 0).then(|| (to_u32(done), to_u32(total)));
    let goal = shorten(task.goal());
    let place = place(task);
    let time = clock(task.active_time(now));
    let line = match task.state() {
        // Only a pause the person made waits for their word; the others end by themselves.
        TaskState::Paused(PauseReason::Held | PauseReason::TakenOver) => {
            format!("Paused · {goal} · {place} · say \"continue\"")
        }
        TaskState::Paused(PauseReason::Stuck) => format!("Waiting for you · {goal} · {place}"),
        _ if task.repeats() && task.is_plan_done() => {
            let wait = task.next_round_at().saturating_sub(now);
            format!("{goal} · round {} done · next in {} · Esc Esc stops", task.round(), clock(wait))
        }
        _ => format!("{goal} · {place} · {time} · Esc Esc stops"),
    };
    Some(Hud { line, progress })
}

/// Where the task is: the step being worked on, with the round when it repeats.
fn place(task: &Task) -> String {
    let (_, total) = task.progress();
    let step = match task.current_step() {
        Some(current) => format!("step {current} of {total}"),
        None => format!("{total} of {total} steps"),
    };
    if task.repeats() { format!("round {}, {step}", task.round()) } else { step }
}

/// A duration as minutes and seconds, `4:05`, or hours too past an hour, `1:02:05`.
fn clock(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

fn shorten(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_GOAL_CHARS).collect();
    if text.chars().count() > MAX_GOAL_CHARS {
        out.push('…');
    }
    out
}

fn to_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_desk::{PLAN_TOOL, STEP_TOOL};

    fn seconds(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    fn planned(arguments: &str) -> TaskDesk {
        let mut desk = TaskDesk::default();
        desk.answer(PLAN_TOOL, Some(arguments), seconds(0));
        desk
    }

    const THREE_STEPS: &str =
        r#"{"goal":"find an ML course","steps":["open Safari","search","open the top result"]}"#;

    #[test]
    fn no_task_shows_nothing() {
        assert_eq!(hud(&TaskDesk::default(), seconds(0)), None);
    }

    #[test]
    fn a_running_task_shows_its_goal_step_time_and_how_to_stop_it() {
        let mut desk = planned(THREE_STEPS);
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"done"}"#), seconds(20));
        assert_eq!(
            hud(&desk, seconds(65)),
            Some(Hud {
                line: "find an ML course · step 2 of 3 · 1:05 · Esc Esc stops".to_owned(),
                progress: Some((1, 3)),
            })
        );
    }

    #[test]
    fn a_paused_task_says_how_to_go_on() {
        let mut desk = planned(THREE_STEPS);
        assert!(desk.pause_by_word(seconds(5)));
        let shown = hud(&desk, seconds(9)).map(|hud| hud.line);
        assert_eq!(shown.as_deref(), Some("Paused · find an ML course · step 1 of 3 · say \"continue\""));
    }

    #[test]
    fn while_the_person_speaks_the_running_line_stays() {
        let mut desk = planned(THREE_STEPS);
        desk.pause_for_person(seconds(5));
        let line = hud(&desk, seconds(9)).map(|hud| hud.line).unwrap_or_default();
        assert!(line.starts_with("find an ML course · step 1 of 3 · "), "{line}");
        assert!(!line.contains("continue"));
    }

    #[test]
    fn a_task_taken_over_says_how_to_go_on() {
        let mut desk = planned(THREE_STEPS);
        assert!(desk.take_over(seconds(5)));
        let line = hud(&desk, seconds(9)).map(|hud| hud.line).unwrap_or_default();
        assert!(line.starts_with("Paused · ") && line.ends_with("say \"continue\""), "{line}");
    }

    #[test]
    fn an_ended_task_shows_nothing() {
        let mut desk = planned(THREE_STEPS);
        desk.stop_by_person(seconds(3));
        assert_eq!(hud(&desk, seconds(4)), None);
    }

    #[test]
    fn a_long_goal_and_a_long_time_are_kept_short() {
        let goal = "a".repeat(100);
        let desk = planned(&format!(r#"{{"goal":"{goal}","steps":["one"]}}"#));
        let line = hud(&desk, seconds(3725)).map(|hud| hud.line).unwrap_or_default();
        assert!(
            line.starts_with(&format!("{}… · step 1 of 1 · 1:02:05", "a".repeat(MAX_GOAL_CHARS))),
            "{line}"
        );
    }

    #[test]
    fn a_repeating_task_between_rounds_says_when_the_next_one_starts() {
        let mut desk = planned(
            r#"{"goal":"check the inbox","steps":["look"],"until":"the invoice is there","every_seconds":60}"#,
        );
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"done"}"#), seconds(10));
        let line = hud(&desk, seconds(15)).map(|hud| hud.line).unwrap_or_default();
        assert!(line.starts_with("check the inbox · round 1 done · next in "), "{line}");
        assert!(line.ends_with(" · Esc Esc stops"), "{line}");
    }

    fn line_of(desk: &TaskDesk, now: u64) -> String {
        hud(desk, seconds(now)).map(|hud| hud.line).unwrap_or_default()
    }

    fn one_step_goal(goal: &str) -> TaskDesk {
        planned(&format!(r#"{{"goal":"{goal}","steps":["one"]}}"#))
    }

    const REPEATING: &str =
        r#"{"goal":"check the inbox","steps":["look"],"until":"it is there","every_seconds":60}"#;

    #[test]
    fn the_clock_reads_minutes_and_seconds_then_hours() {
        assert_eq!(clock(seconds(0)), "0:00");
        assert_eq!(clock(seconds(59)), "0:59");
        assert_eq!(clock(seconds(60)), "1:00");
        assert_eq!(clock(seconds(59 * 60 + 59)), "59:59");
        assert_eq!(clock(seconds(3600)), "1:00:00");
        assert_eq!(clock(seconds(3600 + 62 * 60 + 5)), "2:02:05");
    }

    #[test]
    fn a_running_task_shows_its_clock_from_the_start() {
        let desk = planned(THREE_STEPS);
        assert!(line_of(&desk, 0).contains(" · 0:00 · "));
        assert!(line_of(&desk, 59).contains(" · 0:59 · "));
        assert!(line_of(&desk, 59 * 60 + 59).contains(" · 59:59 · "));
        assert!(line_of(&desk, 3600).contains(" · 1:00:00 · "));
    }

    #[test]
    fn paused_time_is_not_counted_once_the_task_goes_on() {
        let mut desk = planned(THREE_STEPS);
        assert!(desk.pause_by_word(seconds(10)));
        assert!(desk.resume_by_person(seconds(100)));
        // 10 s before the pause, plus 5 s after the resume.
        assert!(line_of(&desk, 105).contains(" · 0:15 · "), "{}", line_of(&desk, 105));
    }

    #[test]
    fn a_paused_task_does_not_show_a_clock() {
        let mut desk = planned(THREE_STEPS);
        assert!(desk.pause_by_word(seconds(10)));
        let line = line_of(&desk, 500);
        assert!(!line.contains("0:10") && !line.contains("8:"), "{line}");
    }

    #[test]
    fn when_every_step_is_done_the_place_counts_the_steps_and_progress_is_full() {
        let mut desk = planned(r#"{"goal":"tidy","steps":["a","b"]}"#);
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"done"}"#), seconds(1));
        desk.answer(STEP_TOOL, Some(r#"{"number":2,"state":"done"}"#), seconds(2));
        let shown = hud(&desk, seconds(3)).expect("the task is still open");
        assert_eq!(shown.line, "tidy · 2 of 2 steps · 0:03 · Esc Esc stops");
        assert_eq!(shown.progress, Some((2, 2)));
    }

    #[test]
    fn a_failed_step_is_shown_as_the_current_one() {
        let mut desk = planned(THREE_STEPS);
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"done"}"#), seconds(1));
        desk.answer(STEP_TOOL, Some(r#"{"number":2,"state":"failed"}"#), seconds(2));
        let shown = hud(&desk, seconds(3)).expect("the task is still open");
        assert!(shown.line.contains("step 2 of 3"), "{}", shown.line);
        assert_eq!(shown.progress, Some((1, 3)));
    }

    #[test]
    fn a_repeating_task_in_its_second_round_shows_the_round_and_step() {
        let mut desk = planned(REPEATING);
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"done"}"#), seconds(5));
        assert!(matches!(desk.start_next_round(seconds(70)), crate::task_desk::Nudge::Continue(_)));
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"doing"}"#), seconds(71));
        let line = line_of(&desk, 72);
        assert!(line.starts_with("check the inbox · round 2, step 1 of 1 · "), "{line}");
        assert!(line.ends_with(" · Esc Esc stops"), "{line}");
    }

    #[test]
    fn the_wait_for_the_next_round_counts_down_and_stops_at_zero() {
        let mut desk = planned(REPEATING);
        desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"done"}"#), seconds(10));
        let wait = |now: u64| line_of(&desk, now);
        // The round began at 0 and repeats every 60 s.
        assert!(wait(10).contains("next in 0:50 "), "{}", wait(10));
        assert!(wait(40).contains("next in 0:20 "), "{}", wait(40));
        assert!(wait(59).contains("next in 0:01 "), "{}", wait(59));
        assert!(wait(60).contains("next in 0:00 "), "{}", wait(60));
        assert!(wait(500).contains("next in 0:00 "), "{}", wait(500));
    }

    #[test]
    fn a_goal_of_exactly_forty_characters_gets_no_ellipsis() {
        let goal = "g".repeat(40);
        let line = line_of(&one_step_goal(&goal), 0);
        assert!(line.starts_with(&format!("{goal} · step 1 of 1")), "{line}");
        assert!(!line.contains('…'), "{line}");
    }

    #[test]
    fn a_goal_of_forty_one_characters_is_cut_with_an_ellipsis() {
        let line = line_of(&one_step_goal(&"g".repeat(41)), 0);
        assert!(line.starts_with(&format!("{}… · step 1 of 1", "g".repeat(40))), "{line}");
    }

    #[test]
    fn emoji_and_arabic_goals_are_cut_on_character_boundaries() {
        for unit in ["🚀", "مرحبا", "é"] {
            let long = unit.repeat(200 / unit.chars().count());
            let line = line_of(&one_step_goal(&long), 0);
            let kept: String = line.chars().take_while(|c| *c != '…').collect();
            assert_eq!(kept.chars().count(), 40, "{line}");
            assert!(line.contains('…'), "{line}");

            let exact: String = unit.chars().cycle().take(40).collect();
            let line = line_of(&one_step_goal(&exact), 0);
            assert!(line.starts_with(&format!("{exact} · step 1 of 1")), "{line}");
            assert!(!line.contains('…'), "{line}");
        }
    }

    #[test]
    fn newlines_and_control_characters_in_the_goal_never_break_the_line() {
        let desk =
            planned(r#"{"goal":"first\nsecond\r\nthird\ttab\u0007bell\u001b[31m red","steps":["one"]}"#);
        let line = line_of(&desk, 0);
        assert!(!line.is_empty());
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.starts_with("first second third tab bell"), "{line:?}");
    }

    #[test]
    fn a_goal_made_only_of_line_breaks_is_refused_so_nothing_is_shown() {
        let desk = planned(r#"{"goal":"\n\n","steps":["one"]}"#);
        assert_eq!(hud(&desk, seconds(0)), None);
    }

    #[test]
    fn a_finished_task_shows_nothing() {
        let mut desk = planned(THREE_STEPS);
        desk.answer(crate::task_desk::FINISH_TOOL, Some(r#"{"summary":"all done"}"#), seconds(5));
        assert_eq!(hud(&desk, seconds(6)), None);
    }

    #[test]
    fn a_task_stopped_by_a_limit_shows_nothing() {
        let mut desk = planned(r#"{"goal":"stuck","steps":["a"]}"#);
        for second in 1..=3 {
            desk.answer(STEP_TOOL, Some(r#"{"number":1,"state":"failed"}"#), seconds(second));
        }
        assert!(!desk.is_open(), "three failures in a row should stop the task");
        assert_eq!(hud(&desk, seconds(4)), None);
    }
}
