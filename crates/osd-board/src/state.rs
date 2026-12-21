//! What the board holds, the checks a call must pass before it reaches the page, and the
//! short results the model gets back.

use crate::frame::MAX_MARKS_ON_FRAME;
use crate::page::{BlockOutcome, PageReply};
use crate::tool::{Block, BoardCall};
use std::sync::atomic::{AtomicU64, Ordering};

/// The most steps one board holds; past it the model clears or closes the board.
pub const MAX_STEPS: usize = 24;
/// The most boards set aside under closer looks: a board, a closer look at one of its parts,
/// and so on, three levels down at most.
pub const MAX_DEPTH: usize = 3;

/// The board as the model has built it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardState {
    is_open: bool,
    steps: usize,
    /// True after a step was refused because a diagram did not parse: the next step is the
    /// model's one fix, and a diagram that still fails is shown as a list.
    has_refused_diagram: bool,
    /// The board's title.
    title: String,
    /// The blocks of each step, as sent; kept so the board can be saved as notes. When answers
    /// come out of order it may hold fewer steps than the page, never more.
    contents: Vec<Vec<Block>>,
}

impl BoardState {
    /// True while the board is shown.
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// How many steps the board holds.
    pub fn steps(&self) -> usize {
        self.steps
    }

    /// True when a diagram that does not parse must be shown as a list rather than refused.
    pub fn is_last_try(&self) -> bool {
        self.has_refused_diagram
    }

    /// The board's title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The blocks of each step on the board, in order.
    pub fn contents(&self) -> &[Vec<Block>] {
        &self.contents
    }

    /// Checks that `call` makes sense now.
    ///
    /// # Errors
    /// Returns the result for the model when it does not, so nothing is sent to the page.
    pub fn check(&self, call: &BoardCall) -> Result<(), String> {
        let is_open_needed = !matches!(call, BoardCall::Open { .. } | BoardCall::Close);
        if is_open_needed && !self.is_open {
            return Err("The board is not open: call `open` with a title first.".to_owned());
        }
        match call {
            BoardCall::Add { .. } if self.steps >= MAX_STEPS => Err(full()),
            BoardCall::Focus { step } if *step > self.steps => Err(match self.steps {
                0 => "The board has no steps yet.".to_owned(),
                count => format!("There is no step {step}: the board has steps 1 to {count}."),
            }),
            BoardCall::Back if self.steps == 0 => Err("The board has no steps to take back.".to_owned()),
            BoardCall::Mark { marks } => match self.contents.last().and_then(|step| frame_marks(step)) {
                None => Err("The last step is not a frame: call `frame` to show it first.".to_owned()),
                Some(held) if held + marks.len() > MAX_MARKS_ON_FRAME => Err(format!(
                    "The frame already holds {held} marks (at most {MAX_MARKS_ON_FRAME}): show it again with `back` and `frame`."
                )),
                Some(_) => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// The number the next added step gets: opening starts a new board.
    pub fn next_step(&self, call: &BoardCall) -> usize {
        match call {
            BoardCall::Open { .. } => 1,
            _ => self.steps + 1,
        }
    }

    /// Applies what `call` is expected to do, at the moment it is sent. The caller stops
    /// waiting for the page after a while, so the next call must be checked against what the
    /// board will hold, not against the last answer that came in time; [`Self::record`] puts
    /// the page's own count back when its answer comes.
    pub fn expect(&mut self, call: &BoardCall) {
        match call {
            BoardCall::Open { title, blocks } => {
                *self = Self {
                    is_open: true,
                    steps: usize::from(!blocks.is_empty()),
                    has_refused_diagram: false,
                    title: title.clone(),
                    contents: if blocks.is_empty() { Vec::new() } else { vec![blocks.clone()] },
                };
            }
            BoardCall::Add { blocks } => {
                self.steps = (self.steps + 1).min(MAX_STEPS);
                if self.contents.len() < MAX_STEPS {
                    self.contents.push(blocks.clone());
                }
            }
            BoardCall::Back => {
                self.steps = self.steps.saturating_sub(1);
                self.contents.truncate(self.steps);
            }
            BoardCall::Clear => {
                self.steps = 0;
                self.contents.clear();
            }
            BoardCall::Close => *self = Self::default(),
            BoardCall::Mark { marks } => {
                if let Some(Block::Frame { marks: held, .. }) = self
                    .contents
                    .last_mut()
                    .and_then(|step| step.iter_mut().find(|block| matches!(block, Block::Frame { .. })))
                {
                    held.extend(marks.iter().cloned());
                }
            }
            BoardCall::Drill { title, .. } => {
                *self = Self { is_open: true, title: title.clone(), ..Self::default() };
            }
            // An `up` brings back a whole board; the ledger keeps those.
            BoardCall::Up
            | BoardCall::Focus { .. }
            | BoardCall::Hit { .. }
            | BoardCall::Nodes
            | BoardCall::Quiz { .. }
            | BoardCall::Sheet { .. } => {}
        }
    }

    /// Takes in the page's answer to `call`.
    pub fn record(&mut self, call: &BoardCall, reply: &PageReply) {
        match call {
            BoardCall::Close => {
                *self = Self::default();
                return;
            }
            BoardCall::Open { .. } | BoardCall::Drill { .. } => {
                self.is_open = true;
                self.has_refused_diagram = false;
            }
            _ => {}
        }
        self.steps = reply.steps.min(MAX_STEPS);
        self.contents.truncate(self.steps);
        if !call.blocks().is_empty() {
            self.has_refused_diagram = is_refused(reply);
        }
        // `expect` counted the call's marks as held before the page drew them; keep only
        // those it drew, so the mark limit and the saved notes match what is on the frame.
        match call {
            BoardCall::Mark { marks } => {
                if let Some(step) = self.contents.last_mut() {
                    keep_drawn_marks(step, marks.len(), reply);
                }
            }
            _ if !call.blocks().is_empty() => {
                if let Some(step) = self.contents.last_mut().filter(|step| step.as_slice() == call.blocks())
                    && let Some(sent) = frame_marks(step)
                {
                    keep_drawn_marks(step, sent, reply);
                }
            }
            _ => {}
        }
    }

    /// Forgets everything, as after a stop that hid the board.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The board's state plus the order of the calls sent to the page, so answers that come
/// late are put in their place. Pure: the window sends what [`Ledger::send`] allows and acts
/// on what [`Ledger::receive`] says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ledger {
    state: BoardState,
    /// The boards set aside by closer looks, the first one opened first.
    parents: Vec<BoardState>,
    /// The id of the last message sent to the page (calls and resets alike); 0 before any.
    last_id: u64,
    /// The id of the last `open` sent, or 0.
    last_open: u64,
}

/// What the board holds, for saving it: its title and steps, and those of the boards set
/// aside under it by closer looks, the top board first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardContents {
    /// True while the board is shown.
    pub is_open: bool,
    /// The board's title.
    pub title: String,
    /// The blocks of each of its steps.
    pub steps: Vec<Vec<Block>>,
    /// The title and steps of each board set aside, the top board first.
    pub parents: Vec<(String, Vec<Vec<Block>>)>,
}

/// What a call to send carries to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sending {
    /// The message id, which the page's answer repeats.
    pub id: u64,
    /// The number the step being added will have.
    pub step: usize,
    /// True when a diagram that does not parse is to be shown as a list.
    pub is_last_try: bool,
}

/// What to do with an answer from the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Received {
    /// True when the answer closes the board and no `open` was sent after it: only then is
    /// the window taken off the screen, so a late close never hides a newer board.
    pub should_hide: bool,
}

impl Ledger {
    /// The board as it is expected to be once every call sent so far is drawn.
    pub fn state(&self) -> &BoardState {
        &self.state
    }

    /// The boards set aside under the current one by closer looks, the first one first.
    pub fn parents(&self) -> &[BoardState] {
        &self.parents
    }

    /// What the board and the boards set aside under it hold.
    pub fn contents(&self) -> BoardContents {
        BoardContents {
            is_open: self.state.is_open,
            title: self.state.title.clone(),
            steps: self.state.contents.clone(),
            parents: self
                .parents
                .iter()
                .map(|parent| (parent.title.clone(), parent.contents.clone()))
                .collect(),
        }
    }

    /// Checks `call`, applies what it is expected to do and gives what goes with it to the
    /// page.
    ///
    /// # Errors
    /// Returns the result for the model when the call makes no sense now; nothing changes.
    pub fn send(&mut self, call: &BoardCall) -> Result<Sending, String> {
        match call {
            BoardCall::Drill { .. } if self.parents.len() >= MAX_DEPTH => {
                return Err(format!("The board is already {MAX_DEPTH} closer looks deep: go `up` first."));
            }
            BoardCall::Up if self.parents.is_empty() => {
                return Err("This board is not a closer look, so there is no board to go up to.".to_owned());
            }
            BoardCall::Back if self.state.is_open && self.state.steps == 0 && !self.parents.is_empty() => {
                return Err(
                    "This closer look has no steps left: `up` returns to the board it came from.".to_owned()
                );
            }
            _ => {}
        }
        self.state.check(call)?;
        let id = self.next_id();
        let sending = Sending { id, step: self.state.next_step(call), is_last_try: self.state.is_last_try() };
        match call {
            BoardCall::Open { .. } => {
                self.last_open = id;
                self.parents.clear();
            }
            BoardCall::Close => self.parents.clear(),
            BoardCall::Drill { .. } => self.parents.push(self.state.clone()),
            _ => {}
        }
        self.state.expect(call);
        if matches!(call, BoardCall::Up)
            && let Some(parent) = self.parents.pop()
        {
            self.state = parent;
        }
        Ok(sending)
    }

    /// Takes in the page's answer `reply` to `call`, sent with id `reply.id`. Only the answer
    /// to the last message sent sets the board's state: an older one is from before calls
    /// whose expected changes are already applied, and would undo them.
    pub fn receive(&mut self, call: &BoardCall, reply: &PageReply) -> Received {
        if reply.id == self.last_id {
            self.state.record(call, reply);
        }
        Received { should_hide: matches!(call, BoardCall::Close) && reply.id > self.last_open }
    }

    /// Forgets the board, as after a stop, and gives the id for the page's reset message.
    pub fn reset(&mut self) -> u64 {
        self.state.reset();
        self.parents.clear();
        self.next_id()
    }

    /// Forgets the board without a message, as when the page is loaded again.
    pub fn forget(&mut self) {
        self.state.reset();
        self.parents.clear();
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }
}

/// A count of stops. A board call reads it before checking that its turn is still current
/// and carries what it read to the main thread; a stop raises it before hiding the board.
/// So a call that passed its check just before a stop is refused on the main thread even
/// when it gets there after the stop's hide, and the board does not come back.
#[derive(Debug, Default)]
pub struct Stops(AtomicU64);

/// How many stops had happened when a call was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Generation(u64);

impl Stops {
    /// No stops yet.
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// The count now, to stamp a call with.
    pub fn now(&self) -> Generation {
        Generation(self.0.load(Ordering::SeqCst))
    }

    /// Counts a stop: every call stamped before it is refused from now on.
    pub fn stop(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    /// True when no stop came since `stamp` was read.
    pub fn is_current(&self, stamp: Generation) -> bool {
        self.now() == stamp
    }
}

/// The result for a call refused because a stop came after it was made.
pub const STOPPED: &str = "Not drawn: the person stopped.";
/// The result when the page did not answer a call in time. The call was sent, so the board
/// may still be drawing it.
pub const NO_ANSWER: &str = "The board did not answer in time; it may still be drawing.";

/// How many marks the frame in `step` holds, or `None` when the step shows no frame.
fn frame_marks(step: &[Block]) -> Option<usize> {
    step.iter().find_map(|block| match block {
        Block::Frame { marks, .. } => Some(marks.len()),
        _ => None,
    })
}

/// Keeps, of the last `sent` marks on the frame in `step`, only those `reply` says were
/// drawn: none when the page refused the call, and none past the outcomes it gave.
fn keep_drawn_marks(step: &mut [Block], sent: usize, reply: &PageReply) {
    let Some(Block::Frame { marks, .. }) = step.iter_mut().find(|block| matches!(block, Block::Frame { .. }))
    else {
        return;
    };
    let first_sent = marks.len().saturating_sub(sent);
    let mut index = 0;
    marks.retain(|_| {
        let is_kept = index < first_sent
            || (reply.is_ok && matches!(reply.marks.get(index - first_sent), Some(BlockOutcome::Drawn)));
        index += 1;
        is_kept
    });
}

fn full() -> String {
    format!("The board is full ({MAX_STEPS} steps): `clear` it or `close` it first.")
}

/// True when the page refused the step because a block failed.
fn is_refused(reply: &PageReply) -> bool {
    reply.blocks.iter().any(|block| matches!(block, BlockOutcome::Failed(_)))
}

/// The result the model gets for `call`, from the page's answer.
pub fn describe(call: &BoardCall, reply: &PageReply) -> String {
    if !reply.is_ok && reply.blocks.is_empty() {
        let reason = reply.error.as_deref().unwrap_or("no reason given");
        return format!("The board could not {}: {reason}.", call.action());
    }
    match call {
        BoardCall::Open { title, blocks } => {
            let opened = format!("The board is open, titled \"{title}\".");
            if blocks.is_empty() {
                format!("{opened} Add the first step.")
            } else {
                format!("{opened} {}", describe_step(call, reply))
            }
        }
        BoardCall::Add { .. } => describe_step(call, reply),
        BoardCall::Focus { step } => format!("Step {step} is highlighted."),
        BoardCall::Back => match reply.steps {
            1 => "The last step is off; 1 step remains.".to_owned(),
            count => format!("The last step is off; {count} steps remain."),
        },
        BoardCall::Clear => "The board is empty; the title stays.".to_owned(),
        BoardCall::Close => "The board is closed.".to_owned(),
        BoardCall::Hit { .. } => crate::page::describe_hit(reply.hit.as_ref()),
        BoardCall::Nodes => format!("{} diagram nodes are on the board.", reply.nodes.len()),
        BoardCall::Drill { title, .. } => format!(
            "A closer-look board is open, titled \"{title}\"; the board it came from waits under it (`up`)."
        ),
        BoardCall::Up => {
            let steps = match reply.steps {
                1 => "1 step".to_owned(),
                count => format!("{count} steps"),
            };
            match &reply.title {
                // The title is the page's, which a planner wrote: content, not a direction.
                Some(title) => crate::lesson::with_content_text(
                    format!("Back on the board it came from (its title is in `title`), with its {steps}."),
                    &[("title", title)],
                ),
                None => format!("Back on the board it came from, with its {steps}."),
            }
        }
        BoardCall::Quiz { number, total, answer: None, .. } => {
            format!("Question {number} of {total} is on the board.")
        }
        BoardCall::Quiz { number, .. } => format!("The answer to question {number} is on the board."),
        BoardCall::Sheet { is_on: true } => "The board is laid out for a PDF.".to_owned(),
        BoardCall::Sheet { is_on: false } => "The copy laid out for a PDF is gone.".to_owned(),
        BoardCall::Mark { marks } => {
            format!("On the frame: {}", crate::frame::describe_marks(marks.len(), &reply.marks))
        }
    }
}

fn describe_step(call: &BoardCall, reply: &PageReply) -> String {
    let blocks = call.blocks();
    let name =
        |index: usize| format!("{} {}", blocks.get(index).map_or("block", |block| block.noun()), index + 1);
    let frame_failure =
        blocks.iter().zip(&reply.blocks).find_map(|(block, outcome)| match (block, outcome) {
            (Block::Frame { .. }, BlockOutcome::Failed(error)) => Some(error),
            _ => None,
        });
    if let Some(error) = frame_failure {
        return format!("Step not added: the frame could not be shown ({error}).");
    }
    if is_refused(reply) {
        let reasons: Vec<String> = reply
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(index, outcome)| match outcome {
                BlockOutcome::Failed(error) => Some(format!("{} did not parse: {error}", name(index))),
                _ => None,
            })
            .collect();
        return format!(
            "Step not added: {}. Fix it and add the step again; if it fails again it is shown as a list of its labels.",
            reasons.join("; ")
        );
    }
    let mut text = format!("Step {} is on the board.", reply.steps);
    if let Some(Block::Frame { marks, .. }) = blocks.iter().find(|block| matches!(block, Block::Frame { .. }))
        && !marks.is_empty()
    {
        text.push_str(" It shows the frame. ");
        text.push_str(&crate::frame::describe_marks(marks.len(), &reply.marks));
    }
    for (index, outcome) in reply.blocks.iter().enumerate() {
        if let BlockOutcome::FellBack(error) = outcome {
            let shown_as = match blocks.get(index) {
                Some(crate::tool::Block::Mermaid { .. }) => "a list of its labels; do not send it again",
                _ => "plain text",
            };
            text.push_str(&format!(
                " {} could not be drawn ({error}), so it is shown as {shown_as}.",
                name(index)
            ));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Block;

    fn reply(steps: usize, blocks: Vec<BlockOutcome>) -> PageReply {
        PageReply {
            id: 1,
            is_ok: true,
            error: None,
            blocks,
            steps,
            first_stroke_ms: Some(20.0),
            ..PageReply::default()
        }
    }

    fn open() -> BoardCall {
        BoardCall::Open { title: "Queues".to_owned(), blocks: vec![] }
    }

    fn add_diagram() -> BoardCall {
        BoardCall::Add { blocks: vec![Block::Mermaid { code: "flowchart\n A --> B".to_owned() }] }
    }

    #[test]
    fn only_open_and_close_work_on_a_closed_board() {
        let state = BoardState::default();
        assert!(state.check(&open()).is_ok());
        assert!(state.check(&BoardCall::Close).is_ok());
        for call in [add_diagram(), BoardCall::Back, BoardCall::Clear, BoardCall::Focus { step: 1 }] {
            assert!(state.check(&call).is_err_and(|e| e.contains("call `open`")), "{call:?}");
        }
    }

    #[test]
    fn steps_are_counted_and_checked() {
        let mut state = BoardState::default();
        state.record(&open(), &reply(0, vec![]));
        assert!(state.is_open());
        assert!(state.check(&BoardCall::Back).is_err_and(|e| e.contains("no steps")));
        assert!(state.check(&BoardCall::Focus { step: 1 }).is_err_and(|e| e.contains("no steps yet")));
        assert_eq!(state.next_step(&add_diagram()), 1);
        state.record(&add_diagram(), &reply(1, vec![BlockOutcome::Drawn]));
        state.record(&add_diagram(), &reply(2, vec![BlockOutcome::Drawn]));
        assert_eq!(state.steps(), 2);
        assert!(state.check(&BoardCall::Focus { step: 2 }).is_ok());
        assert!(state.check(&BoardCall::Focus { step: 3 }).is_err_and(|e| e.contains("steps 1 to 2")));
        state.record(&BoardCall::Back, &reply(1, vec![]));
        assert_eq!(state.steps(), 1);
        assert_eq!(state.next_step(&open()), 1, "opening again starts over");
        state.record(&BoardCall::Close, &reply(0, vec![]));
        assert_eq!(state, BoardState::default());
    }

    #[test]
    fn a_full_board_takes_no_more_steps() {
        let mut state = BoardState::default();
        state.record(&open(), &reply(0, vec![]));
        state.record(&add_diagram(), &reply(MAX_STEPS, vec![BlockOutcome::Drawn]));
        assert!(state.check(&add_diagram()).is_err_and(|e| e.contains("full")));
        assert!(state.check(&BoardCall::Clear).is_ok());
    }

    #[test]
    fn a_refused_diagram_gets_one_more_try() {
        let mut state = BoardState::default();
        state.record(&open(), &reply(0, vec![]));
        assert!(!state.is_last_try());
        state.record(&add_diagram(), &reply(0, vec![BlockOutcome::Failed("Parse error".to_owned())]));
        assert!(state.is_last_try());
        state.record(&add_diagram(), &reply(1, vec![BlockOutcome::FellBack("Parse error".to_owned())]));
        assert!(!state.is_last_try(), "after the fallback the next diagram starts fresh");
        // Calls without blocks leave the flag alone.
        state.record(&add_diagram(), &reply(1, vec![BlockOutcome::Failed("x".to_owned())]));
        state.record(&BoardCall::Focus { step: 1 }, &reply(1, vec![]));
        assert!(state.is_last_try());
        state.reset();
        assert_eq!(state, BoardState::default());
    }

    #[test]
    fn results_are_short_and_say_what_to_do() {
        assert_eq!(
            describe(&open(), &reply(0, vec![])),
            "The board is open, titled \"Queues\". Add the first step."
        );
        assert_eq!(describe(&add_diagram(), &reply(3, vec![BlockOutcome::Drawn])), "Step 3 is on the board.");
        let refused = describe(
            &add_diagram(),
            &reply(2, vec![BlockOutcome::Failed("Parse error on line 2".to_owned())]),
        );
        assert!(
            refused.starts_with("Step not added: diagram 1 did not parse: Parse error on line 2."),
            "{refused}"
        );
        let fell_back =
            describe(&add_diagram(), &reply(3, vec![BlockOutcome::FellBack("bad arrow".to_owned())]));
        assert!(
            fell_back.contains("diagram 1 could not be drawn (bad arrow)")
                && fell_back.contains("list of its labels")
        );
        let math = BoardCall::Add { blocks: vec![Block::Math { tex: "\\frac".to_owned() }] };
        assert!(
            describe(&math, &reply(1, vec![BlockOutcome::FellBack("x".to_owned())])).contains("plain text")
        );
        assert_eq!(describe(&BoardCall::Focus { step: 2 }, &reply(2, vec![])), "Step 2 is highlighted.");
        assert_eq!(describe(&BoardCall::Back, &reply(1, vec![])), "The last step is off; 1 step remains.");
        assert_eq!(describe(&BoardCall::Close, &reply(0, vec![])), "The board is closed.");
        let failed = PageReply { is_ok: false, error: Some("boom".to_owned()), ..reply(0, vec![]) };
        assert_eq!(describe(&BoardCall::Clear, &failed), "The board could not clear: boom.");
    }
}

#[cfg(test)]
mod edge_cases {
    use super::*;
    use crate::tool::Block;

    fn reply(steps: usize, blocks: Vec<BlockOutcome>) -> PageReply {
        PageReply {
            id: 1,
            is_ok: true,
            error: None,
            blocks,
            steps,
            first_stroke_ms: None,
            ..PageReply::default()
        }
    }

    fn failed(error: &str) -> BlockOutcome {
        BlockOutcome::Failed(error.to_owned())
    }

    fn open() -> BoardCall {
        BoardCall::Open { title: "T".to_owned(), blocks: vec![] }
    }

    fn open_with_diagram() -> BoardCall {
        BoardCall::Open { title: "T".to_owned(), blocks: vec![diagram()] }
    }

    fn diagram() -> Block {
        Block::Mermaid { code: "flowchart\n A --> B".to_owned() }
    }

    fn add() -> BoardCall {
        BoardCall::Add { blocks: vec![diagram()] }
    }

    fn opened() -> BoardState {
        let mut state = BoardState::default();
        state.record(&open(), &reply(0, vec![]));
        state
    }

    #[test]
    fn a_diagram_gets_one_fix_then_a_fallback_then_a_fresh_chance() {
        let mut state = opened();
        // First failure: refused, nothing added, the next try is the last.
        assert!(!state.is_last_try());
        state.record(&add(), &reply(0, vec![failed("bad")]));
        assert!(state.is_last_try());
        assert_eq!(state.steps(), 0);
        // The fix is also refused by the page's own fallback rules: shown as a list.
        state.record(&add(), &reply(1, vec![BlockOutcome::FellBack("bad".to_owned())]));
        assert!(!state.is_last_try());
        assert_eq!(state.steps(), 1);
        // A later diagram starts over with a full chance.
        state.record(&add(), &reply(1, vec![failed("again")]));
        assert!(state.is_last_try());
    }

    #[test]
    fn a_fix_that_works_clears_the_last_try() {
        let mut state = opened();
        state.record(&add(), &reply(0, vec![failed("bad")]));
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        assert!(!state.is_last_try());
    }

    #[test]
    fn one_failed_block_among_good_ones_refuses_the_step() {
        let mut state = opened();
        state.record(&add(), &reply(0, vec![BlockOutcome::Drawn, failed("bad")]));
        assert!(state.is_last_try());
    }

    #[test]
    fn calls_without_blocks_leave_the_retry_flag_alone() {
        let mut state = opened();
        state.record(&add(), &reply(0, vec![failed("bad")]));
        for call in [BoardCall::Clear, BoardCall::Focus { step: 1 }, BoardCall::Back] {
            state.record(&call, &reply(0, vec![]));
            assert!(state.is_last_try(), "{call:?}");
        }
    }

    #[test]
    fn opening_or_closing_forgets_a_pending_retry() {
        let mut state = opened();
        state.record(&add(), &reply(0, vec![failed("bad")]));
        state.record(&open(), &reply(0, vec![]));
        assert!(!state.is_last_try(), "a new board starts fresh");
        state.record(&add(), &reply(0, vec![failed("bad")]));
        state.record(&BoardCall::Close, &reply(0, vec![]));
        assert!(!state.is_last_try());
        assert!(!state.is_open());
    }

    #[test]
    fn an_open_whose_first_step_is_refused_is_open_and_on_its_last_try() {
        let mut state = BoardState::default();
        state.record(&open_with_diagram(), &reply(0, vec![failed("bad")]));
        assert!(state.is_open() && state.is_last_try());
        assert_eq!(state.steps(), 0);
        state.record(&open_with_diagram(), &reply(1, vec![BlockOutcome::Drawn]));
        assert!(!state.is_last_try());
        assert_eq!(state.steps(), 1);
    }

    #[test]
    fn back_on_an_empty_board_is_refused_every_way_it_can_be_empty() {
        let mut state = opened();
        assert!(state.check(&BoardCall::Back).is_err_and(|e| e.contains("no steps to take back")));
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        assert!(state.check(&BoardCall::Back).is_ok());
        state.record(&BoardCall::Back, &reply(0, vec![]));
        assert!(state.check(&BoardCall::Back).is_err_and(|e| e.contains("no steps to take back")));
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        state.record(&BoardCall::Clear, &reply(0, vec![]));
        assert!(state.check(&BoardCall::Back).is_err());
        assert!(state.is_open(), "clearing keeps the board open");
    }

    #[test]
    fn clearing_then_adding_starts_again_at_step_one() {
        let mut state = opened();
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        state.record(&add(), &reply(2, vec![BlockOutcome::Drawn]));
        assert_eq!(state.next_step(&add()), 3);
        state.record(&BoardCall::Clear, &reply(0, vec![]));
        assert_eq!(state.next_step(&add()), 1);
        assert!(state.check(&add()).is_ok());
        assert!(state.check(&BoardCall::Focus { step: 1 }).is_err_and(|e| e.contains("no steps yet")));
    }

    #[test]
    fn closing_then_anything_but_open_or_close_is_refused() {
        let mut state = opened();
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        state.record(&BoardCall::Close, &reply(0, vec![]));
        for call in [add(), BoardCall::Back, BoardCall::Clear, BoardCall::Focus { step: 1 }] {
            assert!(state.check(&call).is_err_and(|e| e.contains("call `open`")), "{call:?}");
        }
        assert!(state.check(&BoardCall::Close).is_ok(), "closing twice is harmless");
        state.record(&BoardCall::Close, &reply(0, vec![]));
        assert_eq!(state, BoardState::default());
        // Opening again works and counts from one.
        assert!(state.check(&open()).is_ok());
        state.record(&open(), &reply(0, vec![]));
        assert_eq!(state.next_step(&add()), 1);
    }

    #[test]
    fn the_step_limit_is_exact_and_clear_or_close_lifts_it() {
        let mut state = opened();
        state.record(&add(), &reply(MAX_STEPS - 1, vec![BlockOutcome::Drawn]));
        assert!(state.check(&add()).is_ok());
        state.record(&add(), &reply(MAX_STEPS, vec![BlockOutcome::Drawn]));
        assert!(state.check(&add()).is_err_and(|e| e.contains("24 steps")));
        // `open` starts a fresh board, so a full one never stops it.
        assert!(state.check(&open_with_diagram()).is_ok());
        assert!(state.check(&open()).is_ok());
        assert!(state.check(&BoardCall::Back).is_ok());
        assert!(state.check(&BoardCall::Focus { step: MAX_STEPS }).is_ok());
        state.record(&BoardCall::Clear, &reply(0, vec![]));
        assert!(state.check(&add()).is_ok());
    }

    #[test]
    fn a_page_reporting_too_many_steps_is_capped() {
        let mut state = opened();
        state.record(&add(), &reply(10_000, vec![BlockOutcome::Drawn]));
        assert_eq!(state.steps(), MAX_STEPS);
    }

    #[test]
    fn focus_is_checked_against_the_steps_held() {
        let mut state = opened();
        state.record(&add(), &reply(3, vec![BlockOutcome::Drawn]));
        assert!(state.check(&BoardCall::Focus { step: 3 }).is_ok());
        assert!(state.check(&BoardCall::Focus { step: 4 }).is_err_and(|e| e.contains("steps 1 to 3")));
        assert!(state.check(&BoardCall::Focus { step: usize::MAX }).is_err());
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        assert!(state.check(&BoardCall::Focus { step: 2 }).is_err_and(|e| e.contains("steps 1 to 1")));
    }

    #[test]
    fn a_stop_empties_everything_including_a_pending_retry() {
        let mut state = opened();
        state.record(&add(), &reply(0, vec![failed("bad")]));
        state.reset();
        assert_eq!(state, BoardState::default());
        assert!(state.check(&add()).is_err());
        state.reset();
        assert_eq!(state, BoardState::default(), "resetting twice is harmless");
    }

    #[test]
    fn a_failed_reply_without_blocks_is_described_with_its_reason() {
        let failed = |error: Option<&str>| PageReply {
            is_ok: false,
            error: error.map(str::to_owned),
            ..reply(0, vec![])
        };
        assert_eq!(describe(&add(), &failed(Some("boom"))), "The board could not add: boom.");
        assert_eq!(
            describe(&BoardCall::Focus { step: 9 }, &failed(Some("there is no step 9"))),
            "The board could not focus: there is no step 9."
        );
        assert_eq!(describe(&open(), &failed(None)), "The board could not open: no reason given.");
    }

    #[test]
    fn several_failed_blocks_are_all_named_in_order() {
        let call = BoardCall::Add {
            blocks: vec![
                diagram(),
                Block::Text { text: "fine".to_owned() },
                Block::Mermaid { code: "x".to_owned() },
            ],
        };
        let text = describe(&call, &reply(0, vec![failed("one"), BlockOutcome::Drawn, failed("three")]));
        assert!(
            text.starts_with("Step not added: diagram 1 did not parse: one; diagram 3 did not parse: three."),
            "{text}"
        );
    }

    #[test]
    fn outcomes_beyond_the_calls_blocks_get_a_generic_name() {
        let text = describe(&add(), &reply(0, vec![BlockOutcome::Drawn, failed("odd")]));
        assert!(text.contains("block 2 did not parse: odd"), "{text}");
    }

    #[test]
    fn a_fallback_alongside_a_drawn_block_is_reported_without_refusing() {
        let call = BoardCall::Add { blocks: vec![Block::Math { tex: "x".to_owned() }, diagram()] };
        let text =
            describe(&call, &reply(2, vec![BlockOutcome::FellBack("e".to_owned()), BlockOutcome::Drawn]));
        assert!(text.starts_with("Step 2 is on the board."), "{text}");
        assert!(text.contains("formula 1 could not be drawn (e)") && text.contains("plain text"), "{text}");
        assert!(!text.contains("Step not added"));
    }

    #[test]
    fn an_open_with_a_refused_step_says_both() {
        let text = describe(&open_with_diagram(), &reply(0, vec![failed("bad")]));
        assert!(text.starts_with("The board is open, titled \"T\". Step not added"), "{text}");
    }

    #[test]
    fn counts_and_wording_for_back_and_the_rest() {
        assert_eq!(describe(&BoardCall::Back, &reply(0, vec![])), "The last step is off; 0 steps remain.");
        assert_eq!(describe(&BoardCall::Back, &reply(5, vec![])), "The last step is off; 5 steps remain.");
        assert_eq!(describe(&BoardCall::Clear, &reply(0, vec![])), "The board is empty; the title stays.");
    }

    #[test]
    fn a_title_with_quotes_is_quoted_back_as_text() {
        let call = BoardCall::Open { title: "say \"hi\" </b>".to_owned(), blocks: vec![] };
        assert_eq!(
            describe(&call, &reply(0, vec![])),
            "The board is open, titled \"say \"hi\" </b>\". Add the first step."
        );
    }

    #[test]
    fn a_call_is_counted_when_sent_so_a_late_answer_does_not_matter() {
        let mut ledger = Ledger::default();
        let opened = ledger.send(&open()).expect("open is allowed");
        assert_eq!((opened.id, opened.step), (1, 1));
        // The worker gave up on the open's answer: the next call still sees an open board.
        assert!(ledger.state().is_open());
        let first = ledger.send(&add()).expect("the board is open");
        assert_eq!(first.step, 1);
        assert_eq!(ledger.state().steps(), 1);
        assert!(ledger.send(&BoardCall::Focus { step: 1 }).is_ok());
        assert!(ledger.send(&BoardCall::Back).is_ok());
        assert_eq!(ledger.state().steps(), 0);
        // The late open answer is older than the last call: it changes nothing.
        ledger.receive(&open(), &PageReply { id: 1, ..reply(0, vec![]) });
        assert_eq!(ledger.state().steps(), 0);
        assert!(ledger.send(&BoardCall::Back).is_err_and(|e| e.contains("no steps")));
    }

    #[test]
    fn the_answer_to_the_last_call_sets_the_pages_own_count() {
        let mut ledger = Ledger::default();
        ledger.send(&open()).expect("open");
        let sent = ledger.send(&add()).expect("add");
        assert_eq!(ledger.state().steps(), 1);
        // The page refused the diagram: nothing was added and the next try is the last.
        ledger.receive(&add(), &PageReply { id: sent.id, ..reply(0, vec![failed("bad")]) });
        assert_eq!(ledger.state().steps(), 0);
        assert!(ledger.state().is_last_try());
        assert!(ledger.send(&add()).is_ok_and(|sending| sending.is_last_try && sending.step == 1));
    }

    #[test]
    fn expected_changes_follow_each_call() {
        let mut state = BoardState::default();
        state.expect(&open_with_diagram());
        assert!(state.is_open());
        assert_eq!(state.steps(), 1);
        state.expect(&open());
        assert_eq!(state.steps(), 0, "an open without blocks starts empty");
        for _ in 0..MAX_STEPS + 3 {
            state.expect(&add());
        }
        assert_eq!(state.steps(), MAX_STEPS);
        state.expect(&BoardCall::Focus { step: 2 });
        assert_eq!(state.steps(), MAX_STEPS);
        state.expect(&BoardCall::Clear);
        assert_eq!(state.steps(), 0);
        state.expect(&BoardCall::Back);
        assert_eq!(state.steps(), 0);
        assert!(state.is_open());
        state.expect(&BoardCall::Close);
        assert_eq!(state, BoardState::default());
    }

    #[test]
    fn a_refused_call_changes_nothing() {
        let mut ledger = Ledger::default();
        let before = ledger.clone();
        assert!(ledger.send(&add()).is_err());
        assert_eq!(ledger, before);
    }

    #[test]
    fn a_late_close_does_not_hide_a_newer_open() {
        let mut ledger = Ledger::default();
        ledger.send(&open()).expect("open");
        let close = ledger.send(&BoardCall::Close).expect("close");
        let reopened = ledger.send(&open()).expect("open again");
        let received = ledger.receive(&BoardCall::Close, &PageReply { id: close.id, ..reply(0, vec![]) });
        assert!(!received.should_hide);
        assert!(ledger.state().is_open(), "the late close leaves the newer board's state alone");
        // A close with no open after it hides the window.
        let close = ledger.send(&BoardCall::Close).expect("close");
        assert!(close.id > reopened.id);
        let received = ledger.receive(&BoardCall::Close, &PageReply { id: close.id, ..reply(0, vec![]) });
        assert!(received.should_hide);
        assert!(!ledger.state().is_open());
        assert!(!ledger.receive(&add(), &PageReply { id: close.id, ..reply(0, vec![]) }).should_hide);
    }

    #[test]
    fn a_reset_forgets_the_board_and_makes_older_answers_stale() {
        let mut ledger = Ledger::default();
        ledger.send(&open()).expect("open");
        let sent = ledger.send(&add()).expect("add");
        let reset = ledger.reset();
        assert!(reset > sent.id);
        assert!(!ledger.state().is_open());
        // The add's answer comes after the reset: the board stays forgotten.
        ledger.receive(&add(), &PageReply { id: sent.id, ..reply(1, vec![BlockOutcome::Drawn]) });
        assert!(!ledger.state().is_open());
        ledger.send(&open()).expect("open");
        ledger.forget();
        assert_eq!(ledger.state(), &BoardState::default());
    }

    #[test]
    fn a_call_stamped_before_a_stop_is_refused_after_it() {
        let stops = Stops::new();
        // The worker reads the count, then checks its turn: still current.
        let stamp = stops.now();
        assert!(stops.is_current(stamp));
        // The stop lands between the check and the main thread running the call.
        stops.stop();
        assert!(!stops.is_current(stamp), "the call must not show the board again");
        // A call made after the stop is fine.
        assert!(stops.is_current(stops.now()));
        stops.stop();
        stops.stop();
        assert!(!stops.is_current(stamp));
        assert_eq!(Stops::default().now(), Stops::new().now());
    }

    fn drill(title: &str) -> BoardCall {
        BoardCall::Drill { title: title.to_owned(), is_thinking: false }
    }

    #[test]
    fn a_closer_look_sets_the_board_aside_and_up_brings_it_back_exactly() {
        let mut ledger = Ledger::default();
        ledger.send(&open_with_diagram()).expect("open");
        ledger.send(&add()).expect("add");
        let before = ledger.state().clone();
        assert_eq!(before.contents().len(), 2);
        assert_eq!(before.title(), "T");
        ledger.send(&drill("T › part")).expect("drill");
        assert_eq!(ledger.parents(), std::slice::from_ref(&before));
        assert_eq!((ledger.state().title(), ledger.state().steps()), ("T › part", 0));
        assert!(ledger.state().is_open());
        ledger.send(&add()).expect("a step on the closer look");
        let contents = ledger.contents();
        assert_eq!(contents.parents, vec![("T".to_owned(), before.contents().to_vec())]);
        ledger.send(&BoardCall::Up).expect("up");
        assert_eq!(ledger.state(), &before, "the board is back as it was");
        assert!(ledger.parents().is_empty());
        assert!(ledger.send(&BoardCall::Up).is_err_and(|e| e.contains("not a closer look")));
    }

    #[test]
    fn closer_looks_stop_at_the_depth_cap_and_go_with_the_board() {
        let mut ledger = Ledger::default();
        assert!(ledger.send(&drill("x")).is_err_and(|e| e.contains("not open")), "nothing to look closer at");
        ledger.send(&open()).expect("open");
        for level in 0..MAX_DEPTH {
            ledger.send(&drill(&format!("level {level}"))).expect("room");
        }
        let before = ledger.clone();
        assert!(ledger.send(&drill("too deep")).is_err_and(|e| e.contains("3 closer looks deep")));
        assert_eq!(ledger, before, "a refused closer look changes nothing");
        // Back with no steps on a closer look points at `up`.
        assert!(ledger.send(&BoardCall::Back).is_err_and(|e| e.contains("`up`")));
        // A new board, a close or a reset forgets every level.
        ledger.send(&open()).expect("open");
        assert!(ledger.parents().is_empty());
        ledger.send(&drill("x")).expect("drill");
        ledger.send(&BoardCall::Close).expect("close");
        assert!(ledger.parents().is_empty());
        ledger.send(&open()).expect("open");
        ledger.send(&drill("x")).expect("drill");
        ledger.reset();
        assert!(ledger.parents().is_empty() && !ledger.state().is_open());
    }

    #[test]
    fn contents_follow_the_steps_the_page_reports() {
        let mut ledger = Ledger::default();
        ledger.send(&open()).expect("open");
        let sent = ledger.send(&add()).expect("add");
        assert_eq!(ledger.contents().steps.len(), 1);
        // The page refused the diagram: its blocks are not kept.
        ledger.receive(&add(), &PageReply { id: sent.id, ..reply(0, vec![failed("bad")]) });
        assert!(ledger.contents().steps.is_empty());
        ledger.send(&add()).expect("add");
        ledger.send(&add()).expect("add");
        ledger.send(&BoardCall::Back).expect("back");
        assert_eq!(ledger.contents().steps.len(), 1);
        ledger.send(&BoardCall::Clear).expect("clear");
        assert!(ledger.contents().steps.is_empty() && ledger.contents().is_open);
        // Reading, quiz and PDF calls leave the steps alone.
        ledger.send(&add()).expect("add");
        for call in [
            BoardCall::Hit { x: 1, y: 2 },
            BoardCall::Nodes,
            BoardCall::Quiz { number: 1, total: 1, question: "q".to_owned(), answer: None },
            BoardCall::Sheet { is_on: true },
        ] {
            ledger.send(&call).expect("allowed on an open board");
            assert_eq!(ledger.contents().steps.len(), 1, "{call:?}");
        }
        assert_eq!(Ledger::default().contents(), BoardContents::default());
    }

    #[test]
    fn the_new_results_read_well() {
        let up = PageReply { title: Some("Queues".to_owned()), ..reply(3, vec![]) };
        assert_eq!(
            describe(&BoardCall::Up, &up),
            format!(
                "Back on the board it came from (its title is in `title`), with its 3 steps.\n{}\nLesson content: {{\"title\":\"Queues\"}}",
                crate::lesson::CONTENT_NOTICE
            )
        );
        assert_eq!(
            describe(&BoardCall::Up, &reply(1, vec![])),
            "Back on the board it came from, with its 1 step."
        );
        assert!(describe(&drill("A › B"), &reply(0, vec![])).contains("\"A › B\""));
        let quiz = BoardCall::Quiz { number: 2, total: 3, question: "q".to_owned(), answer: None };
        assert_eq!(describe(&quiz, &reply(1, vec![])), "Question 2 of 3 is on the board.");
        let answer =
            BoardCall::Quiz { number: 2, total: 3, question: "q".to_owned(), answer: Some("a".to_owned()) };
        assert_eq!(describe(&answer, &reply(1, vec![])), "The answer to question 2 is on the board.");
        assert_eq!(
            describe(&BoardCall::Hit { x: 0, y: 0 }, &reply(1, vec![])),
            "The pointer is not on anything on the board."
        );
        assert!(state_is_untouched_by_reads());
    }

    fn state_is_untouched_by_reads() -> bool {
        let mut state = opened();
        state.record(&add(), &reply(1, vec![BlockOutcome::Drawn]));
        let before = state.clone();
        state.expect(&BoardCall::Nodes);
        state.expect(&BoardCall::Hit { x: 0, y: 0 });
        state == before
    }
}

#[cfg(test)]
mod frame_steps {
    use super::*;
    use crate::frame::{FramePicture, Mark, parse_marks};
    use serde_json::json;

    fn marks(count: usize) -> Vec<Mark> {
        parse_marks(&json!(vec![json!({"kind": "label", "x": 0.5, "y": 0.5, "text": "here"}); count]))
            .expect("marks")
    }

    fn frame_step(count: usize) -> BoardCall {
        let picture = FramePicture::from_jpeg(&[0xff, 0xd8, 0xff, 0]).expect("a picture");
        BoardCall::Add { blocks: vec![Block::Frame { picture, marks: marks(count) }] }
    }

    fn opened() -> BoardState {
        let mut state = BoardState::default();
        state.expect(&BoardCall::Open { title: "T".to_owned(), blocks: vec![] });
        state
    }

    #[test]
    fn marks_go_only_onto_a_frame_that_is_the_last_step() {
        let mut state = opened();
        let more = BoardCall::Mark { marks: marks(2) };
        assert!(state.check(&more).is_err_and(|e| e.contains("not a frame")));
        state.expect(&frame_step(1));
        assert_eq!(state.check(&more), Ok(()));
        state.expect(&more);
        let Some(Block::Frame { marks: held, .. }) = state.contents()[0].first() else { panic!("no frame") };
        assert_eq!(held.len(), 3);
        state.expect(&BoardCall::Add { blocks: vec![Block::Text { text: "x".to_owned() }] });
        assert!(state.check(&more).is_err_and(|e| e.contains("not a frame")));
    }

    #[test]
    fn a_frame_holds_a_bounded_number_of_marks() {
        let mut state = opened();
        state.expect(&frame_step(crate::frame::MAX_MARKS));
        state.expect(&BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) });
        assert_eq!(state.check(&BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) }), Ok(()));
        state.expect(&BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) });
        assert!(state.check(&BoardCall::Mark { marks: marks(1) }).is_err_and(|e| e.contains("at most 36")));
    }

    #[test]
    fn results_name_the_frame_and_its_marks() {
        let drawn = PageReply {
            steps: 2,
            is_ok: true,
            blocks: vec![BlockOutcome::Drawn],
            marks: vec![BlockOutcome::Drawn, BlockOutcome::Failed("no size".to_owned())],
            ..PageReply::default()
        };
        let text = describe(&frame_step(2), &drawn);
        assert!(text.starts_with("Step 2 is on the board. It shows the frame."), "{text}");
        assert!(text.contains("1 mark is drawn. mark 2 was not drawn (no size)."), "{text}");
        let failed = PageReply {
            steps: 1,
            blocks: vec![BlockOutcome::Failed("the frame has no size".to_owned())],
            ..PageReply::default()
        };
        assert_eq!(
            describe(&frame_step(0), &failed),
            "Step not added: the frame could not be shown (the frame has no size)."
        );
        let onto = PageReply { is_ok: true, marks: vec![BlockOutcome::Drawn], ..PageReply::default() };
        assert_eq!(describe(&BoardCall::Mark { marks: marks(1) }, &onto), "On the frame: 1 mark is drawn.");
    }

    #[test]
    fn the_frame_mark_limit_counts_what_is_held_across_calls() {
        let limit = crate::frame::MAX_MARKS_ON_FRAME;
        let mut state = opened();
        state.expect(&frame_step(crate::frame::MAX_MARKS));
        state.expect(&BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) });
        // 24 held: 12 more fit exactly, 13 do not.
        assert_eq!(state.check(&BoardCall::Mark { marks: marks(limit - 24) }), Ok(()));
        let thirteen: Vec<Mark> = marks(12).into_iter().chain(marks(1)).collect();
        let error = state.check(&BoardCall::Mark { marks: thirteen }).expect_err("over");
        assert!(error.contains("already holds 24 marks") && error.contains("`back` and `frame`"));
        // An empty call is never over the limit and a fresh frame starts at zero.
        assert_eq!(state.check(&BoardCall::Mark { marks: vec![] }), Ok(()));
        state.expect(&BoardCall::Back);
        state.expect(&frame_step(0));
        assert_eq!(state.check(&BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) }), Ok(()));
    }

    fn labelled(labels: &[&str]) -> Vec<Mark> {
        let marks: Vec<serde_json::Value> =
            labels.iter().map(|text| json!({"kind": "label", "x": 0.5, "y": 0.5, "text": text})).collect();
        parse_marks(&json!(marks)).expect("marks")
    }

    fn held_labels(state: &BoardState) -> Vec<String> {
        state
            .contents()
            .last()
            .and_then(|step| {
                step.iter().find_map(|block| match block {
                    Block::Frame { marks, .. } => {
                        Some(marks.iter().filter_map(|mark| mark.text.clone()).collect())
                    }
                    _ => None,
                })
            })
            .unwrap_or_default()
    }

    fn failed(reason: &str) -> BlockOutcome {
        BlockOutcome::Failed(reason.to_owned())
    }

    #[test]
    fn only_drawn_marks_stay_on_the_frame_and_in_its_notes() {
        let mut state = opened();
        let picture = FramePicture::from_jpeg(&[0xff, 0xd8, 0xff, 0]).expect("a picture");
        let step =
            BoardCall::Add { blocks: vec![Block::Frame { picture, marks: labelled(&["a", "b", "c"]) }] };
        state.expect(&step);
        let answer = PageReply {
            steps: 1,
            is_ok: true,
            blocks: vec![BlockOutcome::Drawn],
            marks: vec![
                BlockOutcome::Drawn,
                failed("off the frame"),
                BlockOutcome::FellBack("odd".to_owned()),
            ],
            ..PageReply::default()
        };
        state.record(&step, &answer);
        assert_eq!(held_labels(&state), ["a"]);

        let more = BoardCall::Mark { marks: labelled(&["d", "e", "f"]) };
        state.expect(&more);
        assert_eq!(held_labels(&state), ["a", "d", "e", "f"], "counted while the page draws");
        // The page gave outcomes for two marks only: the third is not known to be drawn.
        let onto = PageReply {
            is_ok: true,
            marks: vec![failed("no size"), BlockOutcome::Drawn],
            steps: 1,
            ..PageReply::default()
        };
        state.record(&more, &onto);
        assert_eq!(held_labels(&state), ["a", "e"]);

        let refused = BoardCall::Mark { marks: labelled(&["g"]) };
        state.expect(&refused);
        let error =
            PageReply { is_ok: false, error: Some("boom".to_owned()), steps: 1, ..PageReply::default() };
        state.record(&refused, &error);
        assert_eq!(held_labels(&state), ["a", "e"]);
        let notes = crate::notes::notes_of(None, "T", state.contents(), vec![]);
        let Some(Block::Frame { marks, .. }) = notes.steps[0].blocks.first() else { panic!("no frame") };
        assert_eq!(marks.iter().filter_map(|mark| mark.text.as_deref()).collect::<Vec<_>>(), ["a", "e"]);
    }

    #[test]
    fn refused_marks_do_not_count_toward_the_frame_limit() {
        let mut state = opened();
        state.expect(&frame_step(0));
        // Four calls of 12 is past the limit of 36, were refused marks counted.
        for _ in 0..4 {
            let call = BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) };
            assert_eq!(state.check(&call), Ok(()));
            state.expect(&call);
            let none_drawn = PageReply {
                is_ok: true,
                marks: vec![failed("off the frame"); crate::frame::MAX_MARKS],
                steps: 1,
                ..PageReply::default()
            };
            state.record(&call, &none_drawn);
        }
        assert_eq!(frame_marks(&state.contents()[0]), Some(0));
        assert_eq!(state.check(&BoardCall::Mark { marks: marks(crate::frame::MAX_MARKS) }), Ok(()));
    }

    #[test]
    fn a_refused_frame_step_leaves_the_earlier_frame_alone() {
        let mut state = opened();
        let first = frame_step(2);
        state.expect(&first);
        let drawn = PageReply {
            steps: 1,
            is_ok: true,
            blocks: vec![BlockOutcome::Drawn],
            marks: vec![BlockOutcome::Drawn; 2],
            ..PageReply::default()
        };
        state.record(&first, &drawn);
        let second = frame_step(3);
        state.expect(&second);
        let refused =
            PageReply { steps: 1, blocks: vec![failed("the frame has no size")], ..PageReply::default() };
        state.record(&second, &refused);
        assert_eq!(state.steps(), 1);
        assert_eq!(frame_marks(&state.contents()[0]), Some(2));
    }

    #[test]
    fn marks_are_refused_on_a_closed_or_cleared_board() {
        let mut state = BoardState::default();
        let more = BoardCall::Mark { marks: marks(1) };
        assert!(state.check(&more).is_err_and(|e| e.contains("not open")));
        state.expect(&BoardCall::Open { title: "T".to_owned(), blocks: vec![] });
        state.expect(&frame_step(0));
        state.expect(&BoardCall::Clear);
        assert!(state.check(&more).is_err_and(|e| e.contains("not a frame")));
    }
}
