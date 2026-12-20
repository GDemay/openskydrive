//! The task the assistant is working through: what it is for, its plan, what it noted on
//! the way, its limits and where it stands.
//!
//! The app keeps the task, not the model's memory, so it survives a long conversation and
//! a renewed session, and the person can see it. Nothing here does I/O or reads a clock:
//! every time is given as the time since the session began.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Duration;

/// The most steps a plan may have.
pub const MAX_STEPS: usize = 20;
/// The longest goal, step, condition or summary, in characters; longer ones are cut.
pub const MAX_TEXT: usize = 160;
/// How many notes are kept; the oldest go first.
pub const MAX_NOTES: usize = 8;
/// The longest card, in characters.
pub const MAX_CARD: usize = 600;

/// Where one step of the plan stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    /// Not started.
    Todo,
    /// Being worked on.
    Doing,
    /// Finished.
    Done,
    /// Tried and did not work.
    Failed,
    /// Left out on purpose.
    Skipped,
}

impl StepState {
    /// Reads a state as the model names it: todo, doing, done, failed or skipped.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "todo" => Some(Self::Todo),
            "doing" => Some(Self::Doing),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }

    /// The state's name, as the model writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    /// True once nothing more will be done on the step.
    fn is_settled(self) -> bool {
        matches!(self, Self::Done | Self::Skipped)
    }
}

/// One step of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    /// What the step is.
    pub text: String,
    /// Where it stands.
    pub state: StepState,
}

/// A task that goes round again until something is true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeat {
    /// What must be true to stop, in the model's words.
    pub until: String,
    /// The least time between the starts of two rounds.
    pub every: Option<Duration>,
    /// The most rounds.
    pub max_rounds: Option<u32>,
}

/// How far a task may go before it is stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Active time; time spent paused does not count.
    pub time: Duration,
    /// Model calls.
    pub calls: u32,
    /// Failed steps in a row.
    pub failures_in_a_row: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self { time: Duration::from_secs(30 * 60), calls: 300, failures_in_a_row: 3 }
    }
}

/// Which limit a task reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// It ran too long.
    Time,
    /// It made too many calls.
    Calls,
    /// Too many steps failed in a row.
    Failures,
    /// It went round as many times as it may.
    Rounds,
}

impl Limit {
    /// The reason in words, for the person and the model.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Time => "it ran out of time",
            Self::Calls => "it took too many steps",
            Self::Failures => "too many steps failed in a row",
            Self::Rounds => "it went round as many times as it may",
        }
    }
}

/// Why a task is paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    /// The person asked.
    Asked,
    /// The person took over the mouse or the keyboard.
    TakenOver,
    /// The assistant stopped making progress and is waiting for the person.
    Stuck,
    /// The person said "pause" or chose it from the menu: only they can resume it.
    Held,
}

/// Why a task stopped before it was finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The person stopped it.
    Person,
    /// It reached a limit.
    Limit(Limit),
    /// A new plan took its place.
    Replaced,
}

/// Where the task stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    /// Being worked on.
    Running,
    /// Held until the person resumes it.
    Paused(PauseReason),
    /// Done, with the assistant's summary.
    Finished(String),
    /// Ended before it was done.
    Stopped(StopReason),
}

/// Why a change to a task was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaskError {
    /// The goal was empty.
    #[error("the goal is empty")]
    NoGoal,
    /// The plan had no steps, or too many.
    #[error("a plan needs 1 to {MAX_STEPS} steps, not {0}")]
    StepCount(usize),
    /// A step was empty.
    #[error("step {0} is empty")]
    EmptyStep(usize),
    /// A step number outside the plan.
    #[error("there is no step {0}; the plan has {1}")]
    NoSuchStep(usize, usize),
    /// The task has already ended.
    #[error("the task has already ended")]
    Ended,
    /// A limit of zero would stop the task before it began.
    #[error("every limit must be above zero")]
    ZeroLimit,
}

/// The task the assistant is working through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    goal: String,
    steps: Vec<PlanStep>,
    notes: VecDeque<String>,
    repeat: Option<Repeat>,
    limits: Limits,
    state: TaskState,
    /// The round being worked on, from 1.
    round: u32,
    /// When the current round began.
    round_began: Duration,
    calls: u32,
    failures_in_a_row: u32,
    /// The step that failed last, while its failures are being counted.
    failing_step: Option<usize>,
    /// Active time before the current stretch of running.
    active_before: Duration,
    /// When the current stretch of running began; `None` while not running.
    running_since: Option<Duration>,
}

impl Task {
    /// Starts a task at `now` with the first step being worked on. Text is cleaned of
    /// control characters and cut to [`MAX_TEXT`].
    ///
    /// # Errors
    /// The goal or a step is empty, or there are no steps or more than [`MAX_STEPS`].
    pub fn new(
        goal: &str,
        steps: &[&str],
        repeat: Option<Repeat>,
        limits: Limits,
        now: Duration,
    ) -> Result<Self, TaskError> {
        let goal = clean(goal);
        if goal.is_empty() {
            return Err(TaskError::NoGoal);
        }
        if limits.time.is_zero() || limits.calls == 0 || limits.failures_in_a_row == 0 {
            return Err(TaskError::ZeroLimit);
        }
        if steps.is_empty() || steps.len() > MAX_STEPS {
            return Err(TaskError::StepCount(steps.len()));
        }
        let mut plan = Vec::with_capacity(steps.len());
        for (index, step) in steps.iter().enumerate() {
            let text = clean(step);
            if text.is_empty() {
                return Err(TaskError::EmptyStep(index + 1));
            }
            plan.push(PlanStep { text, state: if index == 0 { StepState::Doing } else { StepState::Todo } });
        }
        let repeat = repeat.map(|repeat| Repeat { until: clean(&repeat.until), ..repeat });
        Ok(Self {
            goal,
            steps: plan,
            notes: VecDeque::new(),
            repeat,
            limits,
            state: TaskState::Running,
            round: 1,
            round_began: now,
            calls: 0,
            failures_in_a_row: 0,
            failing_step: None,
            active_before: Duration::ZERO,
            running_since: Some(now),
        })
    }

    /// What the task is for.
    pub fn goal(&self) -> &str {
        &self.goal
    }

    /// The plan.
    pub fn steps(&self) -> &[PlanStep] {
        &self.steps
    }

    /// Where the task stands.
    pub fn state(&self) -> &TaskState {
        &self.state
    }

    /// The round being worked on, from 1.
    pub fn round(&self) -> u32 {
        self.round
    }

    /// The model calls made for the task so far.
    pub fn calls(&self) -> u32 {
        self.calls
    }

    /// True while the task is running or paused, so not yet ended.
    pub fn is_open(&self) -> bool {
        matches!(self.state, TaskState::Running | TaskState::Paused(_))
    }

    /// The number of the step being worked on, from 1, or of the first one not yet done.
    pub fn current_step(&self) -> Option<usize> {
        let doing = self.steps.iter().position(|step| step.state == StepState::Doing);
        doing.or_else(|| self.steps.iter().position(|step| !step.state.is_settled())).map(|index| index + 1)
    }

    /// How many steps are done or skipped, and how many there are.
    pub fn progress(&self) -> (usize, usize) {
        (self.steps.iter().filter(|step| step.state.is_settled()).count(), self.steps.len())
    }

    /// Active time at `now`; time spent paused does not count.
    pub fn active_time(&self, now: Duration) -> Duration {
        self.active_before + self.running_since.map_or(Duration::ZERO, |since| now.saturating_sub(since))
    }

    /// Sets step `number` (from 1) to `state` at `now`, with an optional note. One step is
    /// worked on at a time: beginning one puts any other back to be done later. Once a step
    /// is done or skipped, the next one not yet started is begun. A failed step counts
    /// towards the failure limit, and a done one starts that count again. When the last
    /// step of a repeating task's round is done, its clock stops until the next round, so
    /// the wait between rounds is not counted.
    ///
    /// # Errors
    /// The task has ended, or there is no such step.
    pub fn set_step(
        &mut self,
        number: usize,
        state: StepState,
        note: Option<&str>,
        now: Duration,
    ) -> Result<(), TaskError> {
        if !self.is_open() {
            return Err(TaskError::Ended);
        }
        let count = self.steps.len();
        let Some(index) = number.checked_sub(1).filter(|index| *index < count) else {
            return Err(TaskError::NoSuchStep(number, count));
        };
        if state == StepState::Doing {
            for other in self.steps.iter_mut().filter(|step| step.state == StepState::Doing) {
                other.state = StepState::Todo;
            }
        }
        self.steps[index].state = state;
        match state {
            StepState::Failed => {
                self.failures_in_a_row = self.failures_in_a_row.saturating_add(1);
                self.failing_step = Some(number);
            }
            // Only getting past the step that keeps failing ends the run of failures;
            // finishing some other step does not.
            StepState::Done | StepState::Skipped
                if self.failing_step.is_none_or(|failing| failing == number) =>
            {
                self.failures_in_a_row = 0;
                self.failing_step = None;
            }
            _ => {}
        }
        if let Some(note) = note.map(clean).filter(|note| !note.is_empty()) {
            self.note(&format!("step {number}: {note}"));
        }
        let is_between_steps =
            state.is_settled() && !self.steps.iter().any(|step| step.state == StepState::Doing);
        // A step that failed comes back before anything new is begun.
        let next = self.steps.iter().position(|step| step.state == StepState::Failed);
        let next = next.or_else(|| self.steps.iter().position(|step| step.state == StepState::Todo));
        if is_between_steps && let Some(next) = next.and_then(|index| self.steps.get_mut(index)) {
            next.state = StepState::Doing;
        }
        if self.is_waiting_for_round() {
            self.stop_the_clock(now);
        } else if self.state == TaskState::Running && self.running_since.is_none() {
            // A step reopened between rounds: the round goes on, and so does its clock.
            self.running_since = Some(now);
        }
        Ok(())
    }

    /// True when a repeating task has done its round and waits for the next one.
    fn is_waiting_for_round(&self) -> bool {
        self.repeat.is_some() && self.state == TaskState::Running && self.is_plan_done()
    }

    /// Keeps a note, dropping the oldest once there are [`MAX_NOTES`].
    pub fn note(&mut self, text: &str) {
        let text = clean(text);
        if text.is_empty() {
            return;
        }
        if self.notes.len() == MAX_NOTES {
            self.notes.pop_front();
        }
        self.notes.push_back(text);
    }

    /// Counts a model call made for the task; [`Task::reached_limit`] says whether that
    /// was one too many.
    pub fn record_call(&mut self) {
        self.calls = self.calls.saturating_add(1);
    }

    /// The limit the task has reached at `now`, if any. Checked only while it runs.
    pub fn reached_limit(&self, now: Duration) -> Option<Limit> {
        if self.state != TaskState::Running {
            return None;
        }
        if self.active_time(now) >= self.limits.time {
            Some(Limit::Time)
        } else if self.calls >= self.limits.calls {
            Some(Limit::Calls)
        } else if self.failures_in_a_row >= self.limits.failures_in_a_row {
            Some(Limit::Failures)
        } else {
            None
        }
    }

    /// True for a task that goes round until a condition is met.
    pub fn repeats(&self) -> bool {
        self.repeat.is_some()
    }

    /// True when every step is done or skipped.
    pub fn is_plan_done(&self) -> bool {
        self.steps.iter().all(|step| step.state.is_settled())
    }

    /// For a running, repeating task whose round is done: starts the next round at `now`,
    /// with the steps to do again, failures counted afresh, and the clock running again.
    /// Returns the limit that ends it instead when there are no more rounds, and `None` when
    /// there is no next round to start: the task does not repeat, has ended, is paused, or
    /// its round is not done. The caller waits for [`Task::next_round_at`] first.
    pub fn next_round(&mut self, now: Duration) -> Result<(), Option<Limit>> {
        let Some(repeat) = &self.repeat else {
            return Err(None);
        };
        if self.state != TaskState::Running || !self.is_plan_done() {
            return Err(None);
        }
        if repeat.max_rounds.is_some_and(|most| self.round >= most) {
            return Err(Some(Limit::Rounds));
        }
        self.round = self.round.saturating_add(1);
        self.round_began = now;
        self.failures_in_a_row = 0;
        self.failing_step = None;
        for (index, step) in self.steps.iter_mut().enumerate() {
            step.state = if index == 0 { StepState::Doing } else { StepState::Todo };
        }
        if self.running_since.is_none() {
            self.running_since = Some(now);
        }
        let round = self.round;
        self.note(&format!("round {round} began"));
        Ok(())
    }

    /// The earliest time the next round may start: `every` after this round began.
    pub fn next_round_at(&self) -> Duration {
        let every = self.repeat.as_ref().and_then(|repeat| repeat.every).unwrap_or(Duration::ZERO);
        self.round_began.saturating_add(every)
    }

    /// Pauses a running task at `now`.
    pub fn pause(&mut self, reason: PauseReason, now: Duration) {
        if self.state == TaskState::Running {
            self.stop_the_clock(now);
            self.state = TaskState::Paused(reason);
        }
    }

    /// Resumes a paused task at `now`. Steps that failed are counted afresh.
    pub fn resume(&mut self, now: Duration) {
        if matches!(self.state, TaskState::Paused(_)) {
            self.state = TaskState::Running;
            // Between rounds the clock stays stopped until the next round begins.
            self.running_since = if self.is_waiting_for_round() { None } else { Some(now) };
            self.failures_in_a_row = 0;
            self.failing_step = None;
        }
    }

    /// Ends the task as done, with a summary.
    pub fn finish(&mut self, summary: &str, now: Duration) {
        if self.is_open() {
            self.stop_the_clock(now);
            self.state = TaskState::Finished(clean(summary));
        }
    }

    /// Ends the task before it is done.
    pub fn stop(&mut self, reason: StopReason, now: Duration) {
        if self.is_open() {
            self.stop_the_clock(now);
            self.state = TaskState::Stopped(reason);
        }
    }

    /// A short text of the task for the model and the person, [`MAX_CARD`] characters at
    /// most: the goal and where it stands, the steps, and the latest notes.
    ///
    /// Each part has its own share, so a long plan never hides the step being worked on:
    /// the steps around it are shown, each cut short, with a count of those left out, and
    /// the newest notes fill what room is left.
    pub fn card(&self, now: Duration) -> String {
        let mut card = format!("Task: {}\nState: {}", cut(&self.goal, CARD_LINE), self.state_text(now));
        if let Some(repeat) = &self.repeat {
            let _ = write!(card, "\nUntil: {}", cut(&repeat.until, CARD_LINE));
        }
        // Steps far from the current one give way first, so it always fits.
        let current = self.current_step().map_or(self.steps.len().saturating_sub(1), |number| number - 1);
        let (mut first, mut last) = shown_steps(self.current_step(), self.steps.len());
        let mut steps = self.steps_text(first, last);
        while card.chars().count() + steps.chars().count() > MAX_CARD && last > current + 1 {
            last -= 1;
            steps = self.steps_text(first, last);
        }
        while card.chars().count() + steps.chars().count() > MAX_CARD && first < current {
            first += 1;
            steps = self.steps_text(first, last);
        }
        card.push_str(&steps);
        // The newest notes matter most, so they come first and take the room left.
        let mut notes = String::new();
        for note in self.notes.iter().rev() {
            let line = format!("\n- {}", cut(note, CARD_NOTE));
            let used = card.chars().count() + "\nNotes:".len() + notes.chars().count();
            if used + line.chars().count() > MAX_CARD {
                break;
            }
            notes.push_str(&line);
        }
        if !notes.is_empty() {
            card.push_str("\nNotes:");
            card.push_str(&notes);
        }
        cut(&card, MAX_CARD)
    }

    /// The card's lines for steps `first..last`, with counts of those left out.
    fn steps_text(&self, first: usize, last: usize) -> String {
        let mut text = String::from("\nSteps:");
        if first > 0 {
            let _ = write!(text, "\n({first} earlier)");
        }
        for (index, step) in self.steps.iter().enumerate().take(last).skip(first) {
            let _ = write!(text, "\n{}. [{}] {}", index + 1, step.state.name(), cut(&step.text, CARD_STEP));
        }
        if last < self.steps.len() {
            let _ = write!(text, "\n({} later)", self.steps.len() - last);
        }
        text
    }

    fn state_text(&self, now: Duration) -> String {
        let minutes = self.active_time(now).as_secs() / 60;
        let seconds = self.active_time(now).as_secs() % 60;
        let round = match self.repeat.as_ref().and_then(|repeat| repeat.max_rounds) {
            _ if self.repeat.is_none() => String::new(),
            Some(most) => format!(", round {} of {most}", self.round),
            None => format!(", round {}", self.round),
        };
        let state = match &self.state {
            TaskState::Running => match self.current_step() {
                Some(step) => format!("running, step {step} of {}", self.steps.len()),
                None => "running, every step done".to_owned(),
            },
            TaskState::Paused(PauseReason::Asked) => "paused by the person".to_owned(),
            TaskState::Paused(PauseReason::TakenOver) => "paused: the person took over".to_owned(),
            TaskState::Paused(PauseReason::Stuck) => "paused: no progress, waiting for the person".to_owned(),
            TaskState::Paused(PauseReason::Held) => {
                "paused by the person until they say to continue".to_owned()
            }
            TaskState::Finished(summary) => format!("finished: {}", cut(summary, CARD_LINE)),
            TaskState::Stopped(StopReason::Person) => "stopped by the person".to_owned(),
            TaskState::Stopped(StopReason::Replaced) => "replaced by a new plan".to_owned(),
            TaskState::Stopped(StopReason::Limit(limit)) => format!("stopped: {}", limit.reason()),
        };
        let calls = if self.calls == 1 { "call" } else { "calls" };
        format!("{state}{round}, {minutes} min {seconds} s, {} {calls}", self.calls)
    }

    fn stop_the_clock(&mut self, now: Duration) {
        if let Some(since) = self.running_since.take() {
            self.active_before += now.saturating_sub(since);
        }
    }
}

/// The longest goal or condition on a card, the longest step and the longest note.
const CARD_LINE: usize = 100;
const CARD_STEP: usize = 60;
const CARD_NOTE: usize = 90;
/// The most steps a card shows: a couple before the current one and the rest after it.
const CARD_STEPS: usize = 6;
const CARD_STEPS_BEFORE: usize = 2;

/// Which steps a card shows, as a range of indices `first..last`: up to [`CARD_STEPS`] of
/// them, starting a little before the current step so the model sees where it came from.
fn shown_steps(current: Option<usize>, count: usize) -> (usize, usize) {
    let current = current.map_or(count, |number| number - 1);
    let first = current.saturating_sub(CARD_STEPS_BEFORE).min(count.saturating_sub(CARD_STEPS));
    (first, (first + CARD_STEPS).min(count))
}

/// Characters that change how text is shown without being seen: direction marks,
/// overrides and isolates, which can make a line read backwards, zero-width and other
/// invisible characters, and characters that hide text from the person but not the model.
fn is_hidden_format(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            // Tag characters spell out text nobody sees, and variation selectors past the
            // emoji ones can carry hidden bytes: both are ways to slip words to a model.
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Text from the model made safe and short: one line, no control or hidden format
/// characters, at most [`MAX_TEXT`] characters.
fn clean(text: &str) -> String {
    let line: String = text
        .chars()
        .filter(|character| !is_hidden_format(*character))
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect();
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&line, MAX_TEXT)
}

/// `text` cut to `most` characters, ending in an ellipsis when cut.
fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(most.saturating_sub(1)).collect();
    kept.push('…');
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Duration = Duration::ZERO;

    fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    fn task(steps: &[&str]) -> Task {
        Task::new("find an ML course", steps, None, Limits::default(), START).expect("a valid task")
    }

    #[test]
    fn a_new_task_runs_its_first_step() {
        let task = task(&["open safari", "search for ML course", "open the top result"]);
        assert_eq!(task.state(), &TaskState::Running);
        assert_eq!(task.current_step(), Some(1));
        assert_eq!(task.steps()[0].state, StepState::Doing);
        assert_eq!(task.steps()[1].state, StepState::Todo);
        assert_eq!(task.progress(), (0, 3));
        assert!(task.is_open());
    }

    #[test]
    fn a_plan_needs_a_goal_and_sensible_steps() {
        let new = |goal: &str, steps: &[&str]| Task::new(goal, steps, None, Limits::default(), START);
        assert_eq!(new("  ", &["a"]), Err(TaskError::NoGoal));
        assert_eq!(new("goal", &[]), Err(TaskError::StepCount(0)));
        assert_eq!(new("goal", &["a"; MAX_STEPS + 1]), Err(TaskError::StepCount(MAX_STEPS + 1)));
        assert_eq!(new("goal", &["a", " \n "]), Err(TaskError::EmptyStep(2)));
        assert!(new("goal", &["a"; MAX_STEPS]).is_ok());
    }

    #[test]
    fn finishing_a_step_begins_the_next() {
        let mut task = task(&["one", "two", "three"]);
        task.set_step(1, StepState::Done, None, START).expect("step 1");
        assert_eq!(task.current_step(), Some(2));
        assert_eq!(task.steps()[1].state, StepState::Doing);
        task.set_step(2, StepState::Skipped, Some("already open"), START).expect("step 2");
        assert_eq!(task.current_step(), Some(3));
        task.set_step(3, StepState::Done, None, START).expect("step 3");
        assert!(task.is_plan_done());
        assert_eq!(task.current_step(), None);
        assert_eq!(task.progress(), (3, 3));
    }

    #[test]
    fn a_failed_step_stays_current_and_counts_towards_the_limit() {
        let mut task = task(&["one", "two"]);
        for _ in 0..2 {
            task.set_step(1, StepState::Failed, Some("not found"), START).expect("step 1");
            assert_eq!(task.reached_limit(seconds(1)), None);
        }
        assert_eq!(task.current_step(), Some(1));
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert_eq!(task.reached_limit(seconds(1)), Some(Limit::Failures));
        // A step that works starts the count again.
        task.set_step(1, StepState::Done, None, START).expect("step 1");
        assert_eq!(task.reached_limit(seconds(1)), None);
    }

    #[test]
    fn steps_outside_the_plan_and_ended_tasks_are_refused() {
        let mut task = task(&["one", "two"]);
        assert_eq!(task.set_step(0, StepState::Done, None, START), Err(TaskError::NoSuchStep(0, 2)));
        assert_eq!(task.set_step(3, StepState::Done, None, START), Err(TaskError::NoSuchStep(3, 2)));
        task.finish("done", seconds(5));
        assert_eq!(task.set_step(1, StepState::Done, None, START), Err(TaskError::Ended));
    }

    #[test]
    fn time_spent_paused_does_not_count() {
        let mut task = task(&["one"]);
        task.pause(PauseReason::TakenOver, seconds(60));
        assert_eq!(task.state(), &TaskState::Paused(PauseReason::TakenOver));
        assert_eq!(task.active_time(seconds(600)), seconds(60));
        task.resume(seconds(600));
        assert_eq!(task.active_time(seconds(660)), seconds(120));
        // Limits are not checked while paused.
        task.pause(PauseReason::Asked, seconds(660));
        assert_eq!(task.reached_limit(seconds(99_999)), None);
    }

    #[test]
    fn the_time_and_call_limits_stop_a_running_task() {
        let limits = Limits { time: seconds(100), calls: 3, failures_in_a_row: 3 };
        let mut task = Task::new("goal", &["one"], None, limits, START).expect("a valid task");
        assert_eq!(task.reached_limit(seconds(99)), None);
        assert_eq!(task.reached_limit(seconds(100)), Some(Limit::Time));
        for _ in 0..3 {
            task.record_call();
        }
        assert_eq!(task.calls(), 3);
        assert_eq!(task.reached_limit(seconds(10)), Some(Limit::Calls));
        task.stop(StopReason::Limit(Limit::Calls), seconds(10));
        assert_eq!(task.state(), &TaskState::Stopped(StopReason::Limit(Limit::Calls)));
        assert!(!task.is_open());
    }

    #[test]
    fn resuming_forgives_earlier_failures() {
        let mut task = task(&["one"]);
        for _ in 0..3 {
            task.set_step(1, StepState::Failed, None, START).expect("step 1");
        }
        task.pause(PauseReason::Stuck, seconds(5));
        task.resume(seconds(6));
        assert_eq!(task.reached_limit(seconds(7)), None);
    }

    #[test]
    fn an_ended_task_stays_ended() {
        let mut task = task(&["one"]);
        task.stop(StopReason::Person, seconds(3));
        task.finish("too late", seconds(4));
        task.resume(seconds(5));
        task.pause(PauseReason::Asked, seconds(6));
        assert_eq!(task.state(), &TaskState::Stopped(StopReason::Person));
        assert_eq!(task.active_time(seconds(100)), seconds(3));
    }

    #[test]
    fn a_repeating_task_goes_round_until_its_last_round() {
        let repeat =
            Repeat { until: "the game is over".to_owned(), every: Some(seconds(10)), max_rounds: Some(2) };
        let mut task = Task::new("play chess", &["look", "move"], Some(repeat), Limits::default(), START)
            .expect("a valid task");
        finish_round(&mut task, seconds(3));
        assert!(task.is_plan_done());
        assert_eq!(task.next_round_at(), seconds(10));
        assert_eq!(task.next_round(seconds(12)), Ok(()));
        assert_eq!(task.round(), 2);
        assert_eq!(task.current_step(), Some(1));
        assert_eq!(task.next_round_at(), seconds(22));
        finish_round(&mut task, seconds(25));
        assert_eq!(task.next_round(seconds(30)), Err(Some(Limit::Rounds)));
    }

    #[test]
    fn a_task_that_does_not_repeat_has_no_next_round() {
        let mut task = task(&["one"]);
        assert_eq!(task.next_round(seconds(1)), Err(None));
    }

    #[test]
    fn notes_keep_only_the_latest() {
        let mut task = task(&["one"]);
        for index in 0..(MAX_NOTES + 3) {
            task.note(&format!("note {index}"));
        }
        task.note("   ");
        let card = task.card(seconds(1));
        assert!(!card.contains("note 2\n") && !card.contains("- note 0"), "{card}");
        assert!(card.contains(&format!("- note {}", MAX_NOTES + 2)), "{card}");
    }

    #[test]
    fn the_card_shows_the_goal_the_state_and_the_steps() {
        let mut task = task(&["open safari", "search for ML course"]);
        task.set_step(1, StepState::Done, Some("Safari is open"), START).expect("step 1");
        task.record_call();
        let card = task.card(seconds(75));
        assert_eq!(
            card,
            "Task: find an ML course\nState: running, step 2 of 2, 1 min 15 s, 1 call\nSteps:\n\
             1. [done] open safari\n2. [doing] search for ML course\nNotes:\n- step 1: Safari is open"
        );
    }

    #[test]
    fn the_card_names_why_a_task_ended_and_its_round() {
        let repeat = Repeat { until: "a checkmate".to_owned(), every: None, max_rounds: Some(40) };
        let mut task =
            Task::new("play", &["move"], Some(repeat), Limits::default(), START).expect("a valid task");
        task.stop(StopReason::Limit(Limit::Time), seconds(30));
        let card = task.card(seconds(31));
        assert!(card.contains("State: stopped: it ran out of time, round 1 of 40, 0 min 30 s"), "{card}");
        assert!(card.contains("Until: a checkmate"), "{card}");
    }

    #[test]
    fn the_card_is_never_longer_than_its_limit() {
        let long = "x".repeat(500);
        let steps: Vec<&str> = vec![long.as_str(); MAX_STEPS];
        let mut task = Task::new(&long, &steps, None, Limits::default(), START).expect("a valid task");
        for _ in 0..MAX_NOTES {
            task.note(&long);
        }
        let card = task.card(seconds(1));
        assert!(card.chars().count() <= MAX_CARD, "{}", card.chars().count());
    }

    #[test]
    fn text_from_the_model_is_one_short_clean_line() {
        let task = Task::new("find\n\u{1b}[31mthis\t now", &["step\r\none"], None, Limits::default(), START)
            .expect("a valid task");
        assert_eq!(task.goal(), "find [31mthis now");
        assert_eq!(task.steps()[0].text, "step one");
        assert_eq!(clean(&"é".repeat(400)).chars().count(), MAX_TEXT);
    }

    #[test]
    fn states_are_read_as_the_model_names_them() {
        assert_eq!(StepState::parse(" Done "), Some(StepState::Done));
        assert_eq!(StepState::parse("skipped"), Some(StepState::Skipped));
        assert_eq!(StepState::parse("finished"), None);
    }

    fn limits(time: u64, calls: u32, failures: u32) -> Limits {
        Limits { time: seconds(time), calls, failures_in_a_row: failures }
    }

    fn repeating(every: Option<Duration>, max_rounds: Option<u32>) -> Task {
        let repeat = Repeat { until: "it is over".to_owned(), every, max_rounds };
        Task::new("goal", &["one", "two"], Some(repeat), Limits::default(), START).expect("a valid task")
    }

    /// Finishes every step of a two-step round at `now`.
    fn finish_round(task: &mut Task, now: Duration) {
        task.set_step(1, StepState::Done, None, now).expect("step 1");
        task.set_step(2, StepState::Done, None, now).expect("step 2");
    }

    fn states(task: &Task) -> Vec<StepState> {
        task.steps().iter().map(|step| step.state).collect()
    }

    // Step transitions.

    #[test]
    fn beginning_a_step_puts_the_one_being_worked_on_back_to_todo() {
        let mut task = task(&["one", "two", "three"]);
        task.set_step(3, StepState::Doing, None, START).expect("step 3");
        assert_eq!(states(&task), [StepState::Todo, StepState::Todo, StepState::Doing]);
        assert_eq!(task.current_step(), Some(3));
        task.set_step(2, StepState::Doing, None, START).expect("step 2");
        assert_eq!(states(&task), [StepState::Todo, StepState::Doing, StepState::Todo]);
        assert_eq!(task.current_step(), Some(2));
    }

    #[test]
    fn beginning_a_step_leaves_done_failed_and_skipped_steps_alone() {
        let mut task = task(&["one", "two", "three", "four"]);
        task.set_step(1, StepState::Done, None, START).expect("step 1");
        task.set_step(2, StepState::Failed, None, START).expect("step 2");
        task.set_step(4, StepState::Skipped, None, START).expect("step 4");
        // Nothing was being worked on, so the failed step comes back first.
        assert_eq!(states(&task), [StepState::Done, StepState::Doing, StepState::Todo, StepState::Skipped]);
        task.set_step(2, StepState::Failed, None, START).expect("step 2");
        task.set_step(3, StepState::Doing, None, START).expect("step 3");
        assert_eq!(states(&task), [StepState::Done, StepState::Failed, StepState::Doing, StepState::Skipped]);
    }

    #[test]
    fn finishing_another_step_does_not_end_a_run_of_failures() {
        let mut task =
            Task::new("goal", &["one", "two", "three"], None, limits(1000, 100, 3), START).expect("a task");
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        task.set_step(3, StepState::Done, None, START).expect("step 3");
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert_eq!(task.reached_limit(seconds(1)), Some(Limit::Failures));
    }

    #[test]
    fn a_later_step_done_begins_the_next_todo_only_when_none_is_doing() {
        let mut task = task(&["one", "two", "three"]);
        // Step 1 is still doing, so finishing step 3 starts nothing.
        task.set_step(3, StepState::Done, None, START).expect("step 3");
        assert_eq!(states(&task), [StepState::Doing, StepState::Todo, StepState::Done]);
        // With nothing doing, the first Todo (not the one after step 3) begins.
        task.set_step(1, StepState::Todo, None, START).expect("step 1");
        task.set_step(3, StepState::Done, None, START).expect("step 3");
        assert_eq!(states(&task), [StepState::Doing, StepState::Todo, StepState::Done]);
    }

    #[test]
    fn a_done_step_can_be_reopened() {
        let mut task = task(&["one", "two"]);
        task.set_step(1, StepState::Done, None, START).expect("step 1");
        task.set_step(1, StepState::Todo, None, START).expect("step 1");
        assert_eq!(states(&task), [StepState::Todo, StepState::Doing]);
        assert_eq!(task.progress(), (0, 2));
        // Step 2 is the one being worked on, so it is current.
        assert_eq!(task.current_step(), Some(2));
    }

    #[test]
    fn a_reopened_plan_with_nothing_doing_points_at_the_first_unsettled_step() {
        let mut task = task(&["one", "two"]);
        task.set_step(1, StepState::Todo, None, START).expect("step 1");
        assert_eq!(states(&task), [StepState::Todo, StepState::Todo]);
        assert_eq!(task.current_step(), Some(1));
    }

    #[test]
    fn skipping_the_failed_step_moves_on_and_ends_its_run_of_failures() {
        let mut task = Task::new("goal", &["one", "two"], None, limits(1000, 100, 2), START).expect("a task");
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert_eq!(task.current_step(), Some(1));
        task.set_step(1, StepState::Skipped, None, START).expect("step 1");
        assert_eq!(states(&task), [StepState::Skipped, StepState::Doing]);
        assert_eq!(task.progress(), (1, 2));
        // The run of failures ended with the skip: it takes two more to reach the limit.
        task.set_step(2, StepState::Failed, None, START).expect("step 2");
        assert_eq!(task.reached_limit(seconds(1)), None);
        task.set_step(2, StepState::Failed, None, START).expect("step 2");
        assert_eq!(task.reached_limit(seconds(1)), Some(Limit::Failures));
    }

    #[test]
    fn a_long_plan_always_shows_the_current_step_on_a_full_card() {
        let goal = "g".repeat(MAX_TEXT);
        let step = "s".repeat(MAX_TEXT);
        let steps: Vec<&str> = vec![step.as_str(); MAX_STEPS];
        let repeat = Repeat { until: "u".repeat(MAX_TEXT), every: None, max_rounds: Some(9) };
        let mut task = Task::new(&goal, &steps, Some(repeat), Limits::default(), START).expect("a task");
        for number in 1..MAX_STEPS {
            task.set_step(number, StepState::Done, Some(&"n".repeat(MAX_TEXT)), START).expect("a step");
        }
        let card = task.card(seconds(1));
        assert!(card.chars().count() <= MAX_CARD, "{card}");
        assert!(card.contains(&format!("{MAX_STEPS}. [doing]")), "{card}");
        task.finish(&"f".repeat(MAX_TEXT), seconds(2));
        let card = task.card(seconds(2));
        assert!(
            card.chars().count() <= MAX_CARD && card.contains(&format!("{MAX_STEPS}. [doing]")),
            "{card}"
        );
    }

    #[test]
    fn a_failed_step_is_not_settled_so_the_plan_is_not_done() {
        let mut task = task(&["one"]);
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert!(!task.is_plan_done());
    }

    #[test]
    fn a_note_can_go_with_a_step_in_every_state() {
        for state in
            [StepState::Todo, StepState::Doing, StepState::Done, StepState::Failed, StepState::Skipped]
        {
            let mut task = task(&["one", "two"]);
            task.set_step(2, state, Some("because"), START).expect("step 2");
            let card = task.card(seconds(1));
            assert!(card.ends_with("- step 2: because"), "{state:?}: {card}");
        }
    }

    #[test]
    fn a_blank_step_note_is_skipped() {
        let mut task = task(&["one"]);
        task.set_step(1, StepState::Done, Some("  \n \u{200b}"), START).expect("step 1");
        assert!(!task.card(seconds(1)).contains("Notes:"));
        task.set_step(1, StepState::Done, Some(" fine \n"), START).expect("step 1");
        assert!(task.card(seconds(1)).ends_with("Notes:\n- step 1: fine"));
    }

    #[test]
    fn a_step_can_be_set_while_the_task_is_paused() {
        let mut task = task(&["one", "two"]);
        task.pause(PauseReason::Asked, seconds(5));
        assert_eq!(task.set_step(1, StepState::Done, None, START), Ok(()));
        assert_eq!(states(&task), [StepState::Done, StepState::Doing]);
        assert_eq!(task.state(), &TaskState::Paused(PauseReason::Asked));
    }

    #[test]
    fn a_step_cannot_be_set_after_the_task_finished_or_was_stopped() {
        let mut finished = task(&["one"]);
        finished.finish("ok", seconds(1));
        assert_eq!(finished.set_step(1, StepState::Done, None, START), Err(TaskError::Ended));
        let mut stopped = task(&["one"]);
        stopped.stop(StopReason::Replaced, seconds(1));
        assert_eq!(stopped.set_step(1, StepState::Done, None, START), Err(TaskError::Ended));
    }

    // Limits.

    #[test]
    fn failures_are_forgiven_by_a_pause_and_counted_again_after() {
        let mut task = task(&["one"]);
        for _ in 0..2 {
            task.set_step(1, StepState::Failed, None, START).expect("step 1");
        }
        task.pause(PauseReason::TakenOver, seconds(1));
        task.resume(seconds(2));
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert_eq!(task.reached_limit(seconds(3)), None);
        for _ in 0..2 {
            task.set_step(1, StepState::Failed, None, START).expect("step 1");
        }
        assert_eq!(task.reached_limit(seconds(3)), Some(Limit::Failures));
    }

    #[test]
    fn when_several_limits_are_reached_time_comes_first_then_calls_then_failures() {
        let mut task = Task::new("goal", &["one"], None, limits(10, 1, 1), START).expect("a task");
        task.record_call();
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert_eq!(task.reached_limit(seconds(10)), Some(Limit::Time));
        assert_eq!(task.reached_limit(seconds(9)), Some(Limit::Calls));
        let mut only_failures = Task::new("goal", &["one"], None, limits(10, 5, 1), START).expect("a task");
        only_failures.set_step(1, StepState::Failed, None, START).expect("step 1");
        assert_eq!(only_failures.reached_limit(seconds(9)), Some(Limit::Failures));
    }

    #[test]
    fn counting_calls_stops_at_the_largest_number() {
        let mut task = task(&["one"]);
        task.calls = u32::MAX - 1;
        task.record_call();
        assert_eq!(task.calls(), u32::MAX);
        task.record_call();
        assert_eq!(task.calls(), u32::MAX);
    }

    #[test]
    fn a_zero_limit_is_refused() {
        let new = |limits: Limits| Task::new("goal", &["one"], None, limits, START);
        assert_eq!(new(limits(0, 5, 5)), Err(TaskError::ZeroLimit));
        assert_eq!(new(limits(100, 0, 5)), Err(TaskError::ZeroLimit));
        assert_eq!(new(limits(100, 5, 0)), Err(TaskError::ZeroLimit));
        assert_eq!(new(limits(0, 0, 0)), Err(TaskError::ZeroLimit));
        assert!(new(limits(1, 1, 1)).is_ok());
    }

    #[test]
    fn no_limit_is_reported_once_the_task_ended() {
        let mut task = Task::new("goal", &["one"], None, limits(1, 1, 1), START).expect("a task");
        task.finish("done", START);
        assert_eq!(task.reached_limit(seconds(1000)), None);
    }

    #[test]
    fn the_default_limits_are_half_an_hour_300_calls_and_3_failures() {
        let limits = Limits::default();
        assert_eq!(limits.time, seconds(1800));
        assert_eq!((limits.calls, limits.failures_in_a_row), (300, 3));
    }

    // Clock.

    #[test]
    fn active_time_adds_up_over_several_pauses() {
        let mut task = task(&["one"]);
        task.pause(PauseReason::Asked, seconds(10));
        task.resume(seconds(100));
        task.pause(PauseReason::Stuck, seconds(130));
        task.resume(seconds(500));
        assert_eq!(task.active_time(seconds(520)), seconds(10 + 30 + 20));
        task.pause(PauseReason::Asked, seconds(520));
        assert_eq!(task.active_time(seconds(9000)), seconds(60));
    }

    #[test]
    fn resuming_a_running_task_changes_nothing() {
        let mut task = task(&["one"]);
        task.resume(seconds(50));
        assert_eq!(task.state(), &TaskState::Running);
        assert_eq!(task.active_time(seconds(100)), seconds(100));
    }

    #[test]
    fn pausing_twice_keeps_the_first_reason_and_time() {
        let mut task = task(&["one"]);
        task.pause(PauseReason::Asked, seconds(10));
        task.pause(PauseReason::TakenOver, seconds(50));
        assert_eq!(task.state(), &TaskState::Paused(PauseReason::Asked));
        assert_eq!(task.active_time(seconds(99)), seconds(10));
    }

    #[test]
    fn finishing_or_stopping_a_paused_task_does_not_count_the_pause() {
        let mut finished = task(&["one"]);
        finished.pause(PauseReason::Asked, seconds(60));
        finished.finish("all done", seconds(600));
        assert_eq!(finished.state(), &TaskState::Finished("all done".to_owned()));
        assert_eq!(finished.active_time(seconds(900)), seconds(60));
        let mut stopped = task(&["one"]);
        stopped.pause(PauseReason::Asked, seconds(60));
        stopped.stop(StopReason::Person, seconds(600));
        assert_eq!(stopped.active_time(seconds(900)), seconds(60));
    }

    #[test]
    fn a_summary_is_cleaned() {
        let mut task = task(&["one"]);
        task.finish("  all\n  done\t ", seconds(1));
        assert_eq!(task.state(), &TaskState::Finished("all done".to_owned()));
    }

    #[test]
    fn a_time_before_the_start_counts_as_no_time_and_does_not_panic() {
        let mut task = Task::new("goal", &["one"], None, Limits::default(), seconds(100)).expect("a task");
        assert_eq!(task.active_time(seconds(50)), Duration::ZERO);
        assert_eq!(task.reached_limit(seconds(50)), None);
        task.pause(PauseReason::Asked, seconds(40));
        assert_eq!(task.active_time(seconds(0)), Duration::ZERO);
        task.resume(seconds(30));
        task.finish("ok", seconds(10));
        assert_eq!(task.active_time(seconds(5)), Duration::ZERO);
    }

    // Repeat.

    #[test]
    fn with_no_most_rounds_a_task_goes_round_again_and_again() {
        let mut task = repeating(None, None);
        for round in 2..=50 {
            finish_round(&mut task, seconds(u64::from(round)));
            assert_eq!(task.next_round(seconds(u64::from(round))), Ok(()));
            assert_eq!(task.round(), round);
        }
    }

    #[test]
    fn one_round_at_most_refuses_the_first_next_round() {
        let mut task = repeating(None, Some(1));
        finish_round(&mut task, seconds(1));
        assert_eq!(task.next_round(seconds(1)), Err(Some(Limit::Rounds)));
        assert_eq!(task.round(), 1);
        assert!(task.is_plan_done());
    }

    #[test]
    fn zero_rounds_at_most_also_refuses() {
        let mut task = repeating(None, Some(0));
        finish_round(&mut task, seconds(1));
        assert_eq!(task.next_round(seconds(1)), Err(Some(Limit::Rounds)));
    }

    #[test]
    fn a_new_round_makes_every_step_fresh_again() {
        let mut task = repeating(None, None);
        finish_round(&mut task, seconds(4));
        assert_eq!(task.next_round(seconds(5)), Ok(()));
        assert_eq!(states(&task), [StepState::Doing, StepState::Todo]);
        assert_eq!(task.progress(), (0, 2));
    }

    #[test]
    fn with_no_wait_between_rounds_the_next_may_start_when_this_began() {
        let mut task = repeating(None, None);
        assert_eq!(task.next_round_at(), START);
        finish_round(&mut task, seconds(40));
        assert_eq!(task.next_round(seconds(42)), Ok(()));
        assert_eq!(task.next_round_at(), seconds(42));
    }

    #[test]
    fn a_task_that_does_not_repeat_may_go_on_at_its_round_start() {
        assert_eq!(task(&["one"]).next_round_at(), START);
    }

    #[test]
    fn the_until_text_is_cleaned_and_cut() {
        let long = "y".repeat(MAX_TEXT + 40);
        let make = |until: &str| {
            let repeat = Repeat { until: until.to_owned(), every: None, max_rounds: None };
            Task::new("goal", &["one"], Some(repeat), Limits::default(), START).expect("a task")
        };
        assert!(make("  the\n\u{1b} game   is over ").card(START).contains("\nUntil: the game is over\n"));
        let card = make(&long).card(START);
        let until = card.lines().find(|line| line.starts_with("Until: ")).expect("an until line");
        assert_eq!(until.chars().count(), "Until: ".len() + CARD_LINE);
        assert!(until.ends_with('\u{2026}'));
    }

    // Card.

    #[test]
    fn the_card_says_why_a_task_is_paused() {
        let cases = [
            (PauseReason::Asked, "State: paused by the person, "),
            (PauseReason::TakenOver, "State: paused: the person took over, "),
            (PauseReason::Stuck, "State: paused: no progress, waiting for the person, "),
        ];
        for (reason, wording) in cases {
            let mut task = task(&["one"]);
            task.pause(reason, seconds(1));
            let card = task.card(seconds(500));
            assert!(card.contains(wording), "{card}");
            // The clock stood still at the pause.
            assert!(card.contains("0 min 1 s"), "{card}");
        }
    }

    #[test]
    fn the_card_says_how_a_task_ended() {
        let mut finished = task(&["one"]);
        finished.finish("found it", seconds(61));
        assert!(finished.card(seconds(99)).contains("State: finished: found it, 1 min 1 s, 0 calls"));
        let cases = [
            (StopReason::Person, "State: stopped by the person, "),
            (StopReason::Replaced, "State: replaced by a new plan, "),
            (StopReason::Limit(Limit::Time), "State: stopped: it ran out of time, "),
            (StopReason::Limit(Limit::Calls), "State: stopped: it took too many steps, "),
            (StopReason::Limit(Limit::Failures), "State: stopped: too many steps failed in a row, "),
            (StopReason::Limit(Limit::Rounds), "State: stopped: it went round as many times as it may, "),
        ];
        for (reason, wording) in cases {
            let mut task = task(&["one"]);
            task.stop(reason, seconds(1));
            let card = task.card(seconds(1));
            assert!(card.contains(wording), "{card}");
        }
    }

    #[test]
    fn the_card_says_every_step_done_when_all_are_settled() {
        let mut task = task(&["one", "two"]);
        task.set_step(1, StepState::Done, None, START).expect("step 1");
        task.set_step(2, StepState::Skipped, None, START).expect("step 2");
        let card = task.card(seconds(1));
        assert!(card.contains("State: running, every step done, "), "{card}");
        assert!(card.contains("2. [skipped] two"), "{card}");
    }

    #[test]
    fn the_card_names_a_failed_step() {
        let mut task = task(&["one"]);
        task.set_step(1, StepState::Failed, None, START).expect("step 1");
        let card = task.card(seconds(1));
        assert!(card.contains("running, step 1 of 1"), "{card}");
        assert!(card.contains("1. [failed] one"), "{card}");
    }

    #[test]
    fn the_card_has_no_until_line_without_a_repeat_and_no_round() {
        let card = task(&["one"]).card(seconds(1));
        assert!(!card.contains("Until"), "{card}");
        assert!(!card.contains("round"), "{card}");
        assert!(!card.contains("Notes:"), "{card}");
    }

    #[test]
    fn the_card_shows_the_round_with_or_without_a_most() {
        let mut open = repeating(None, None);
        finish_round(&mut open, seconds(1));
        open.next_round(seconds(1)).expect("round 2");
        assert!(open.card(seconds(1)).contains("running, step 1 of 2, round 2, "));
        let capped = repeating(None, Some(5));
        assert!(capped.card(seconds(1)).contains("running, step 1 of 2, round 1 of 5, "));
    }

    #[test]
    fn the_card_puts_the_newest_note_first() {
        let mut task = task(&["one"]);
        task.note("older");
        task.note("newer");
        let card = task.card(seconds(1));
        let newer = card.find("- newer").expect("the newer note");
        let older = card.find("- older").expect("the older note");
        assert!(newer < older, "{card}");
    }

    #[test]
    fn the_card_counts_characters_not_bytes_for_accents_and_emoji() {
        for glyph in ["\u{e9}", "\u{1f600}", "a\u{301}"] {
            let long = glyph.repeat(500);
            let steps: Vec<&str> = vec![long.as_str(); MAX_STEPS];
            let mut task = Task::new(&long, &steps, None, Limits::default(), START).expect("a task");
            for _ in 0..MAX_NOTES {
                task.note(&long);
            }
            let card = task.card(seconds(1));
            assert!(card.chars().count() <= MAX_CARD, "{glyph}: {}", card.chars().count());
            assert!(card.contains("1. ["), "{glyph}");
        }
    }

    #[test]
    fn a_short_card_is_not_cut() {
        let card = task(&["one"]).card(seconds(1));
        assert!(card.chars().count() < MAX_CARD);
        assert!(!card.ends_with('\u{2026}'));
    }

    // clean, cut and parse.

    #[test]
    fn runs_of_whitespace_collapse_to_one_space() {
        assert_eq!(clean("  a \t\n  b\u{a0}\u{a0}c   "), "a b c");
    }

    #[test]
    fn text_of_only_control_characters_or_spaces_becomes_empty() {
        assert_eq!(clean("\u{1b}\u{7}\r\n\t\u{0}"), "");
        assert_eq!(clean(""), "");
        assert_eq!(clean("   "), "");
    }

    #[test]
    fn text_of_exactly_the_longest_length_is_not_cut() {
        let exact = "\u{e9}".repeat(MAX_TEXT);
        assert_eq!(clean(&exact), exact);
        let one_more = "\u{e9}".repeat(MAX_TEXT + 1);
        let cut_text = clean(&one_more);
        assert_eq!(cut_text.chars().count(), MAX_TEXT);
        assert!(cut_text.ends_with('\u{2026}'));
    }

    #[test]
    fn cutting_to_nothing_or_one_character_does_not_panic() {
        assert_eq!(cut("abc", 0), "\u{2026}");
        assert_eq!(cut("abc", 1), "\u{2026}");
        assert_eq!(cut("", 0), "");
    }

    #[test]
    fn state_names_are_read_in_any_case_and_an_empty_one_is_nothing() {
        assert_eq!(StepState::parse("TODO"), Some(StepState::Todo));
        assert_eq!(StepState::parse("Doing"), Some(StepState::Doing));
        assert_eq!(StepState::parse("dOnE"), Some(StepState::Done));
        assert_eq!(StepState::parse("FAILED"), Some(StepState::Failed));
        assert_eq!(StepState::parse("\tSkipped\n"), Some(StepState::Skipped));
        assert_eq!(StepState::parse(""), None);
        assert_eq!(StepState::parse("   "), None);
        assert_eq!(StepState::parse("do ne"), None);
    }

    // Rules for rounds, the card budget and hidden characters.

    #[test]
    fn a_round_that_is_not_done_does_not_go_round() {
        let mut task = repeating(None, None);
        assert_eq!(task.next_round(seconds(1)), Err(None));
        task.set_step(1, StepState::Done, None, seconds(1)).expect("step 1");
        assert_eq!(task.next_round(seconds(1)), Err(None));
        assert_eq!(task.round(), 1);
        task.set_step(2, StepState::Failed, None, seconds(1)).expect("step 2");
        assert_eq!(task.next_round(seconds(1)), Err(None));
    }

    #[test]
    fn a_paused_or_ended_task_does_not_go_round() {
        let mut paused = repeating(None, None);
        finish_round(&mut paused, seconds(1));
        paused.pause(PauseReason::Asked, seconds(2));
        assert_eq!(paused.next_round(seconds(3)), Err(None));
        let mut stopped = repeating(None, None);
        finish_round(&mut stopped, seconds(1));
        stopped.stop(StopReason::Person, seconds(2));
        assert_eq!(stopped.next_round(seconds(3)), Err(None));
        let mut finished = repeating(None, None);
        finish_round(&mut finished, seconds(1));
        finished.finish("ok", seconds(2));
        assert_eq!(finished.next_round(seconds(3)), Err(None));
    }

    #[test]
    fn a_new_round_forgets_failures_and_leaves_a_note() {
        let limits = limits(1000, 100, 3);
        let repeat = Repeat { until: "over".to_owned(), every: None, max_rounds: None };
        let mut task = Task::new("goal", &["one", "two"], Some(repeat), limits, START).expect("a task");
        task.set_step(1, StepState::Failed, None, seconds(1)).expect("step 1");
        task.set_step(1, StepState::Failed, None, seconds(1)).expect("step 1");
        // Settling the failing step ends its run of failures.
        task.set_step(1, StepState::Skipped, None, seconds(1)).expect("step 1");
        task.set_step(2, StepState::Done, None, seconds(1)).expect("step 2");
        assert_eq!(task.reached_limit(seconds(1)), None);
        assert_eq!(task.next_round(seconds(2)), Ok(()));
        assert_eq!(task.reached_limit(seconds(2)), None);
        assert!(task.card(seconds(2)).ends_with("- round 2 began"));
    }

    #[test]
    fn the_wait_between_rounds_is_not_counted() {
        let mut task = repeating(Some(seconds(600)), None);
        finish_round(&mut task, seconds(30));
        assert_eq!(task.active_time(seconds(30)), seconds(30));
        assert_eq!(task.active_time(seconds(400)), seconds(30));
        assert_eq!(task.reached_limit(seconds(100_000)), None);
        assert_eq!(task.next_round(seconds(630)), Ok(()));
        assert_eq!(task.active_time(seconds(640)), seconds(40));
    }

    #[test]
    fn resuming_during_the_wait_between_rounds_does_not_restart_the_clock() {
        let mut task = repeating(Some(seconds(600)), None);
        task.pause(PauseReason::Asked, seconds(5));
        finish_round(&mut task, seconds(10));
        task.resume(seconds(100));
        assert_eq!(task.state(), &TaskState::Running);
        assert_eq!(task.active_time(seconds(400)), seconds(5));
        assert_eq!(task.next_round(seconds(500)), Ok(()));
        assert_eq!(task.active_time(seconds(510)), seconds(15));
    }

    #[test]
    fn a_task_that_does_not_repeat_keeps_its_clock_when_the_plan_is_done() {
        let mut task = task(&["one"]);
        task.set_step(1, StepState::Done, None, seconds(10)).expect("step 1");
        assert_eq!(task.active_time(seconds(50)), seconds(50));
    }

    #[test]
    fn reopening_a_step_in_the_wait_between_rounds_restarts_the_clock() {
        // Questionable: the clock stopped when the round was done and nothing restarts it
        // if a step is reopened before `next_round`, so the time is not counted.
        let mut task = repeating(Some(seconds(600)), None);
        finish_round(&mut task, seconds(30));
        task.set_step(2, StepState::Doing, None, seconds(40)).expect("step 2");
        assert!(!task.is_plan_done());
        assert_eq!(task.active_time(seconds(100)), seconds(90));
    }

    #[test]
    fn the_card_gives_one_call_and_many_calls_their_own_wording() {
        let mut task = task(&["one"]);
        assert!(task.card(START).contains(", 0 calls"));
        task.record_call();
        assert!(task.card(START).contains(", 1 call\n"));
        task.record_call();
        assert!(task.card(START).contains(", 2 calls\n"));
    }

    #[test]
    fn the_card_cuts_the_goal_and_each_step_and_note_to_their_own_share() {
        let long = "w".repeat(150);
        let mut task = Task::new(&long, &[long.as_str()], None, Limits::default(), START).expect("a task");
        task.note(&long);
        let card = task.card(START);
        let line =
            |prefix: &str| card.lines().find(|line| line.starts_with(prefix)).expect("a line").to_owned();
        assert_eq!(line("Task: ").chars().count(), "Task: ".len() + CARD_LINE);
        assert_eq!(line("1. [doing] ").chars().count(), "1. [doing] ".len() + CARD_STEP);
        assert_eq!(line("- ").chars().count(), "- ".len() + CARD_NOTE);
    }

    #[test]
    fn a_long_plan_shows_a_window_round_the_current_step_and_a_note() {
        let names: Vec<String> = (1..=MAX_STEPS).map(|number| format!("step number {number}")).collect();
        let steps: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut task = Task::new("goal", &steps, None, Limits::default(), START).expect("a task");
        task.set_step(15, StepState::Doing, Some("halfway there"), START).expect("step 15");
        let card = task.card(START);
        assert!(card.contains("15. [doing] step number 15"), "{card}");
        assert!(card.contains("(12 earlier)"), "{card}");
        assert!(card.contains("(2 later)"), "{card}");
        assert!(card.contains("13. [todo]") && card.contains("18. [todo]"), "{card}");
        assert!(!card.contains("12. [") && !card.contains("19. ["), "{card}");
        assert!(card.contains("- step 15: halfway there"), "{card}");
        assert!(card.chars().count() <= MAX_CARD);
    }

    #[test]
    fn the_step_window_stays_inside_the_plan() {
        assert_eq!(shown_steps(Some(1), 20), (0, 6));
        assert_eq!(shown_steps(Some(3), 20), (0, 6));
        assert_eq!(shown_steps(Some(4), 20), (1, 7));
        assert_eq!(shown_steps(Some(20), 20), (14, 20));
        assert_eq!(shown_steps(Some(2), 3), (0, 3));
        assert_eq!(shown_steps(None, 20), (14, 20));
        assert_eq!(shown_steps(None, 2), (0, 2));
    }

    #[test]
    fn a_short_plan_shows_no_earlier_or_later_lines() {
        let card = task(&["one", "two", "three"]).card(START);
        assert!(!card.contains("earlier") && !card.contains("later"), "{card}");
    }

    #[test]
    fn notes_are_added_newest_first_only_while_the_card_stays_within_its_limit() {
        let long = "n".repeat(MAX_TEXT);
        let mut task = Task::new("goal", &["one", "two"], None, Limits::default(), START).expect("a task");
        for index in 0..MAX_NOTES {
            task.note(&format!("{index}{long}"));
        }
        let card = task.card(START);
        assert!(card.chars().count() <= MAX_CARD, "{}", card.chars().count());
        let kept = card.matches("\n- ").count();
        assert!((1..MAX_NOTES).contains(&kept), "{kept} notes in {card}");
        // The newest notes are the ones kept, and each is whole up to its own cut.
        for index in (MAX_NOTES - kept)..MAX_NOTES {
            let note = cut(&format!("{index}{long}"), CARD_NOTE);
            assert!(card.contains(&format!("- {note}")), "{index} missing in {card}");
        }
        assert!(!card.contains("- 0n"), "{card}");
    }

    #[test]
    fn hidden_direction_and_zero_width_characters_are_removed() {
        for hidden in [
            '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}',
            '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{feff}',
        ] {
            assert_eq!(clean(&format!("ab{hidden}cd")), "abcd", "{:x}", u32::from(hidden));
        }
        assert_eq!(clean("\u{202e}txet\u{202c}"), "txet");
        assert_eq!(clean("\u{200b}\u{feff}"), "");
        // Characters just outside the ranges stay.
        assert_eq!(clean("a\u{200a}b"), "a b");
        assert_eq!(clean("a\u{2070}b"), "a\u{2070}b");
    }

    #[test]
    fn invisible_text_meant_only_for_the_model_is_removed() {
        // "ok" followed by tag characters spelling "open terminal".
        let smuggled: String = "ok"
            .chars()
            .chain(
                "open terminal"
                    .chars()
                    .map(|letter| char::from_u32(0xE0000 + u32::from(letter)).unwrap_or('?')),
            )
            .collect();
        assert_eq!(clean(&smuggled), "ok");
        for hidden in [
            '\u{00ad}',
            '\u{034f}',
            '\u{180e}',
            '\u{2060}',
            '\u{206f}',
            '\u{e0001}',
            '\u{e0100}',
            '\u{e01ef}',
        ] {
            assert_eq!(clean(&format!("a{hidden}b")), "ab", "{:x}", u32::from(hidden));
        }
        // Emoji keep their own variation selector.
        assert_eq!(clean("\u{2764}\u{fe0f}"), "\u{2764}\u{fe0f}");
    }
}
