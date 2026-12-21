//! Measures the board: how often a model's Mermaid diagrams render the first time, and how
//! soon the first stroke is painted. The board's window is kept far off every screen, so
//! nothing appears while it runs.
//!
//! Usage: `cargo run -p osd-board --example board_eval -- [--offline | --t3] [--out FILE] [--shots DIR] [--notes DIR]`.
//! Without `--offline` it asks the text model (`OSD_EVAL_MODEL`, default the locator's) to write
//! 30 diagrams, which spends tokens; the key comes from `OPENAI_API_KEY` or the keychain item
//! the app uses, and is never printed. `--offline` renders hand-written diagrams instead.
//! `--t3`, offline too, checks pointing (every node of six diagrams found by its centre),
//! a closer look and the way back up, the quiz, and saving notes with a PDF into `--notes`.
//! `--t4 --frame JPEG`, offline too, shows the JPEG as a frame step and draws six marks of
//! each kind on it, checking that every mark drew and timing the first stroke; it also reads
//! the frame's text with its boxes and checks the instructions for each tutor mode.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use osd_board::page::BlockOutcome;
use osd_board::{Block, BoardCall, BoardHandle, Placement};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The API key. No `Debug`, so it cannot end up in a message by accident.
struct ApiKey(String);

impl ApiKey {
    fn new(text: &str) -> Self {
        Self(text.trim().to_owned())
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

const ENDPOINT: &str = "https://api.openai.com/v1/responses";
const KEYCHAIN_SERVICE: &str = "com.aiagent.apikey.openai";
const KEYCHAIN_ACCOUNT: &str = "default";
const DEFAULT_MODEL: &str = "gpt-6-luna";
const CALL_WAIT: Duration = Duration::from_secs(3);
/// How many diagrams are asked for at once.
const PARALLEL: usize = 6;

/// The concepts and the diagram kind each is asked for.
const CONCEPTS: [(&str, &str); 30] = [
    ("how an HTTP request is handled by a web server with a cache", "flowchart"),
    ("the steps of compiling a C program", "flowchart"),
    ("binary search on a sorted array", "flowchart"),
    ("how a git merge with conflicts is resolved", "flowchart"),
    ("the CI/CD pipeline from commit to production", "flowchart"),
    ("how DNS resolves a domain name", "flowchart"),
    ("the TCP three-way handshake", "sequence"),
    ("OAuth 2 authorization code flow", "sequence"),
    ("a client calling a REST API that queries a database", "sequence"),
    ("TLS handshake", "sequence"),
    ("publish/subscribe messaging with a broker", "sequence"),
    ("the lifecycle of an operating system process", "state"),
    ("a traffic light controller", "state"),
    ("an order in an online shop from cart to delivery", "state"),
    ("a TCP connection's states", "state"),
    ("the classes of a simple library management system", "class"),
    ("the observer design pattern", "class"),
    ("shapes with inheritance and polymorphism", "class"),
    ("the model-view-controller pattern", "class"),
    ("a blog with users, posts and comments", "ER"),
    ("a school with students, courses and enrolments", "ER"),
    ("an e-commerce database with customers, orders and products", "ER"),
    ("a hospital with doctors, patients and appointments", "ER"),
    ("the main areas of machine learning", "mindmap"),
    ("what makes up a computer", "mindmap"),
    ("the parts of a web application", "mindmap"),
    ("the topics of cloud computing", "mindmap"),
    ("the history of programming languages", "timeline"),
    ("the evolution of the web", "timeline"),
    ("the history of artificial intelligence", "timeline"),
];

/// Diagrams written by hand, for a check that needs no network.
const OFFLINE: [(&str, &str); 8] = [
    (
        "TCP handshake",
        "sequenceDiagram\n  participant C as Client\n  participant S as Server\n  C->>S: SYN\n  S-->>C: SYN-ACK\n  C->>S: ACK",
    ),
    (
        "Request handling",
        "flowchart LR\n  A[\"Request\"] --> B{\"In cache?\"}\n  B -->|yes| C[\"Serve copy\"]\n  B -->|no| D[\"Ask origin\"] --> E[\"Store\"] --> C",
    ),
    (
        "Process states",
        "stateDiagram-v2\n  [*] --> Ready\n  Ready --> Running: scheduled\n  Running --> Waiting: I/O\n  Waiting --> Ready: done\n  Running --> [*]: exit",
    ),
    (
        "Shapes",
        "classDiagram\n  class Shape {\n    +area() float\n  }\n  Shape <|-- Circle\n  Shape <|-- Square\n  class Circle {\n    +radius float\n  }",
    ),
    (
        "Blog",
        "erDiagram\n  USER ||--o{ POST : writes\n  POST ||--o{ COMMENT : has\n  USER ||--o{ COMMENT : writes",
    ),
    (
        "Machine learning",
        "mindmap\n  root((ML))\n    Supervised\n      Regression\n      Classification\n    Unsupervised\n      Clustering\n    Reinforcement",
    ),
    ("The web", "timeline\n  title The web\n  1991 : First website\n  2004 : Web 2.0\n  2015 : HTTP/2"),
    ("Broken on purpose", "flowchart LR\n  A[Start --> B("),
];

struct Options {
    is_offline: bool,
    is_t3: bool,
    is_t4: bool,
    frame: Option<PathBuf>,
    out: PathBuf,
    shots: Option<PathBuf>,
    notes: PathBuf,
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let mut options = Options {
        is_offline: false,
        is_t3: false,
        is_t4: false,
        frame: None,
        out: PathBuf::from("board-eval.txt"),
        shots: None,
        notes: std::env::temp_dir().join("osd-t3-notes"),
    };
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--offline" => options.is_offline = true,
            "--t3" => options.is_t3 = true,
            "--t4" => options.is_t4 = true,
            "--frame" => options.frame = arguments.next().map(PathBuf::from),
            "--notes" => options.notes = arguments.next().map(PathBuf::from).unwrap_or(options.notes),
            "--out" => options.out = arguments.next().map(PathBuf::from).unwrap_or(options.out),
            "--shots" => options.shots = arguments.next().map(PathBuf::from),
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("must start on the main thread");
        std::process::exit(1);
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let Some(board) = osd_board::install(mtm, Placement::Offscreen) else {
        eprintln!("no screen, or the board page was not found");
        std::process::exit(1);
    };
    std::thread::spawn(move || {
        let code = match run(board, &options) {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("board_eval: {error}");
                1
            }
        };
        std::process::exit(code);
    });
    app.run();
}

fn run(board: BoardHandle, options: &Options) -> Result<(), String> {
    let loading = Instant::now();
    while !board.is_ready() {
        if loading.elapsed() > Duration::from_secs(20) {
            return Err("the board page did not load in 20 s".to_owned());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let load_ms = loading.elapsed().as_secs_f64() * 1000.0;
    let report = if options.is_t4 {
        let frame = options.frame.as_deref().ok_or("--t4 needs --frame JPEG")?;
        t4::run(board, frame, &options.shots)?
    } else if options.is_t3 {
        t3::run(board, &options.shots, &options.notes)?
    } else if options.is_offline {
        offline(board, options)?
    } else {
        live(board, options)?
    };
    let report = format!("Page load to ready: {load_ms:.0} ms\n{report}");
    std::fs::write(&options.out, &report).map_err(|error| format!("could not write the report: {error}"))?;
    eprintln!("{report}");
    Ok(())
}

/// One diagram's run on the board.
struct Trial {
    title: String,
    kind: String,
    code: String,
    first: Result<(), String>,
    /// After a refusal: whether the model's fix drew, or how it fell back.
    retry: Option<Result<(), String>>,
    first_stroke_ms: Option<f64>,
    round_trip_ms: f64,
}

fn offline(board: BoardHandle, options: &Options) -> Result<String, String> {
    let mut trials = Vec::new();
    for (index, (title, code)) in OFFLINE.iter().enumerate() {
        let mut trial = draw(board, title, "hand-written", code);
        if trial.first.is_err() {
            // The second try of the same code shows the fallback list.
            trial.retry = Some(add(board, code).0);
        }
        if let Some(folder) = &options.shots {
            shoot(board, folder, index, title);
        }
        trials.push(trial);
    }
    shoot_mixed(board, options);
    Ok(summary("HAND-WRITTEN diagrams (offline check, no model involved)", &trials))
}

fn live(board: BoardHandle, options: &Options) -> Result<String, String> {
    let key = api_key()?;
    let model = std::env::var("OSD_EVAL_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(90)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let started = Instant::now();
    let mut answers: Vec<Result<String, String>> = Vec::new();
    for chunk in CONCEPTS.chunks(PARALLEL) {
        let results: Vec<Result<String, String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|(concept, kind)| {
                    let (agent, key, model) = (&agent, &key, &model);
                    scope.spawn(move || ask(agent, key, model, &first_prompt(concept, kind)))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_else(|_| Err("thread failed".to_owned())))
                .collect()
        });
        answers.extend(results);
    }
    let generation_s = started.elapsed().as_secs_f64();
    let mut trials = Vec::new();
    for (index, ((concept, kind), answer)) in CONCEPTS.iter().zip(answers).enumerate() {
        let answer = answer.unwrap_or_else(|error| format!("(no answer: {error})"));
        let code = match diagram_code(&answer) {
            Ok(code) => code,
            Err(error) => {
                // In a session the model gets this reason as the call's result and tries again.
                let prompt = format!(
                    "{}\n\nYou answered:\n{answer}\nThe result was: {error}\nWrite the arguments again. Answer with the JSON arguments only.",
                    first_prompt(concept, kind)
                );
                let retry = ask(&agent, &key, &model, &prompt)
                    .and_then(|text| diagram_code(&text))
                    .and_then(|fixed| add(board, &fixed).0);
                trials.push(Trial {
                    title: (*concept).to_owned(),
                    kind: (*kind).to_owned(),
                    code: format!("(unusable answer)\n{answer}"),
                    first: Err(format!("no usable call: {error}")),
                    retry: Some(retry),
                    first_stroke_ms: None,
                    round_trip_ms: 0.0,
                });
                continue;
            }
        };
        let mut trial = draw(board, concept, kind, &code);
        if let Err(result) = &trial.first {
            // As in a session: the model gets the result and sends its fix once.
            let prompt = retry_prompt(concept, kind, &code, result);
            trial.retry = Some(
                ask(&agent, &key, &model, &prompt)
                    .and_then(|text| diagram_code(&text))
                    .and_then(|fixed| add(board, &fixed).0),
            );
        }
        if let Some(folder) = &options.shots
            && index % 5 == 0
        {
            shoot(board, folder, index, concept);
        }
        trials.push(trial);
    }
    let heading = format!(
        "MODEL-WRITTEN diagrams: {} concepts, model {model}, written in {generation_s:.0} s",
        CONCEPTS.len()
    );
    let mut text = summary(&heading, &trials);
    text.push_str("\nSources:\n");
    for (index, trial) in trials.iter().enumerate() {
        let _ = writeln!(text, "--- {} {} ({})\n{}", index + 1, trial.title, trial.kind, trial.code);
    }
    Ok(text)
}

/// Opens a fresh board titled `title` and adds `code` as its first step.
fn draw(board: BoardHandle, title: &str, kind: &str, code: &str) -> Trial {
    let _ = board.call(BoardCall::Open { title: title.to_owned(), blocks: vec![] }, CALL_WAIT);
    let started = Instant::now();
    let (first, first_stroke_ms) = add(board, code);
    Trial {
        title: title.to_owned(),
        kind: kind.to_owned(),
        code: code.to_owned(),
        first,
        retry: None,
        first_stroke_ms,
        round_trip_ms: started.elapsed().as_secs_f64() * 1000.0,
    }
}

/// Adds a step with one diagram: `Ok` when drawn as written, else the result text.
fn add(board: BoardHandle, code: &str) -> (Result<(), String>, Option<f64>) {
    let call = BoardCall::Add { blocks: vec![Block::Mermaid { code: code.to_owned() }] };
    let outcome = board.call(call, CALL_WAIT);
    let Some(reply) = outcome.reply else { return (Err(outcome.text), None) };
    let is_drawn = reply.blocks.iter().all(|block| *block == BlockOutcome::Drawn) && !reply.blocks.is_empty();
    (if is_drawn { Ok(()) } else { Err(outcome.text) }, reply.first_stroke_ms)
}

fn shoot(board: BoardHandle, folder: &std::path::Path, index: usize, title: &str) {
    // Long enough for the draw-on animation to finish.
    std::thread::sleep(Duration::from_millis(1600));
    let name: String =
        title.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(40).collect();
    let path = folder.join(format!("board-{:02}-{name}.png", index + 1));
    if let Err(error) = board.snapshot_png(path.clone(), Duration::from_secs(5)) {
        eprintln!("snapshot {}: {error}", path.display());
    }
}

/// A board with every kind of block, as a lesson would build it.
fn shoot_mixed(board: BoardHandle, options: &Options) {
    let Some(folder) = &options.shots else { return };
    let calls = [
        r#"{"action":"open","title":"Why quicksort is fast"}"#,
        r#"{"action":"add","blocks":[{"type":"mermaid","code":"flowchart TD\n  A[\"Pick a pivot\"] --> B[\"Split: smaller | larger\"]\n  B --> C[\"Sort each side\"]\n  C --> D[\"Join\"]"}]}"#,
        r#"{"action":"add","blocks":[{"type":"math","tex":"T(n) = 2\\,T\\left(\\tfrac{n}{2}\\right) + O(n) = O(n \\log n)"}]}"#,
        r#"{"action":"add","blocks":[{"type":"code","lang":"python","text":"def quicksort(xs):\n    if len(xs) < 2:\n        return xs\n    pivot, *rest = xs\n    return (quicksort([x for x in rest if x < pivot]) + [pivot]\n            + quicksort([x for x in rest if x >= pivot]))"}]}"#,
        r#"{"action":"add","blocks":[{"type":"bullets","items":["Average: n log n","Worst: n squared, with a bad pivot","Sorts in place"]},{"type":"note","text":"A random pivot makes the worst case rare."}]}"#,
        r#"{"action":"focus","step":2}"#,
    ];
    for arguments in calls {
        match osd_board::parse_call(arguments) {
            Ok(call) => {
                let outcome = board.call(call, CALL_WAIT);
                eprintln!("{}", outcome.text);
            }
            Err(error) => eprintln!("bad sample call: {error}"),
        }
    }
    shoot(board, folder, 98, "mixed-lesson");
}

fn summary(heading: &str, trials: &[Trial]) -> String {
    let count = trials.len();
    let first_ok = trials.iter().filter(|trial| trial.first.is_ok()).count();
    let retried: Vec<&Trial> = trials.iter().filter(|trial| trial.retry.is_some()).collect();
    let retry_ok = retried.iter().filter(|trial| matches!(trial.retry, Some(Ok(())))).count();
    let mut strokes: Vec<f64> = trials.iter().filter_map(|trial| trial.first_stroke_ms).collect();
    strokes.sort_by(f64::total_cmp);
    let mut trips: Vec<f64> =
        trials.iter().filter(|trial| trial.first.is_ok()).map(|trial| trial.round_trip_ms).collect();
    trips.sort_by(f64::total_cmp);
    let mut text = format!("{heading}\n");
    let _ = writeln!(text, "First-try renders: {first_ok}/{count} ({:.0}%)", percent(first_ok, count));
    let _ = writeln!(
        text,
        "Retries: {} needed, {retry_ok} drew after the fix ({:.0}%); the rest were shown as label lists",
        retried.len(),
        percent(retry_ok, retried.len())
    );
    let _ = writeln!(
        text,
        "First painted stroke (apply to first frame, page clock): p50 {} ms, p90 {} ms, max {} ms, over {} renders",
        quantile(&strokes, 0.5),
        quantile(&strokes, 0.9),
        quantile(&strokes, 1.0),
        strokes.len()
    );
    let _ = writeln!(
        text,
        "Round trip (Rust call to the page's answer, drawn steps): p50 {} ms, p90 {} ms",
        quantile(&trips, 0.5),
        quantile(&trips, 0.9)
    );
    text.push('\n');
    for (index, trial) in trials.iter().enumerate() {
        let first = match &trial.first {
            Ok(()) => "ok".to_owned(),
            Err(error) => format!("FAILED: {error}"),
        };
        let retry = match &trial.retry {
            None => String::new(),
            Some(Ok(())) => " | retry: ok".to_owned(),
            Some(Err(error)) => format!(" | retry: {error}"),
        };
        let stroke = trial.first_stroke_ms.map_or("-".to_owned(), |ms| format!("{ms:.0} ms"));
        let _ = writeln!(
            text,
            "{:>2}. [{}] {} — first stroke {stroke} — {first}{retry}",
            index + 1,
            trial.kind,
            trial.title
        );
    }
    text
}

fn percent(part: usize, whole: usize) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 * 100.0 / whole as f64 }
}

/// The `q` quantile of sorted values (nearest rank), or `-` when there are none.
fn quantile(sorted: &[f64], q: f64) -> String {
    if sorted.is_empty() {
        return "-".to_owned();
    }
    let rank = ((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    format!("{:.0}", sorted[rank - 1])
}

fn system_prompt() -> String {
    let (description, parameters) = osd_board::spec(false);
    format!(
        "{}\nThe `{}` tool: {description}\nIts arguments follow this JSON schema: {parameters}",
        osd_engine::instructions::TEACHING,
        osd_board::TOOL_NAME
    )
}

fn first_prompt(concept: &str, kind: &str) -> String {
    format!(
        "The person says: \"Can you explain {concept} on the board?\" The board is already open with a title. \
         Write the arguments of your next `board` call: an `add` step whose one block is a Mermaid {kind} diagram. \
         Answer with the JSON arguments only."
    )
}

fn retry_prompt(concept: &str, kind: &str, code: &str, result: &str) -> String {
    let call = json!({"action": "add", "blocks": [{"type": "mermaid", "code": code}]});
    format!(
        "{}\n\nYou called `board` with {call}\nThe result was: {result}\nWrite the arguments of the call that fixes it. Answer with the JSON arguments only.",
        first_prompt(concept, kind)
    )
}

fn ask(agent: &ureq::Agent, key: &ApiKey, model: &str, prompt: &str) -> Result<String, String> {
    let body = json!({
        "model": model,
        "reasoning": { "effort": "low" },
        "store": false,
        "input": [
            { "role": "system", "content": system_prompt() },
            { "role": "user", "content": prompt },
        ],
    });
    let mut response = agent
        .post(ENDPOINT)
        .header("Authorization", &format!("Bearer {}", key.0))
        .send_json(body)
        .map_err(|_| "the request failed".to_owned())?;
    let status = response.status().as_u16();
    let value: Value =
        response.body_mut().read_json().map_err(|_| format!("unreadable answer (status {status})"))?;
    if status != 200 {
        // Never the body of a 401/403: it can quote part of the key.
        return Err(match status {
            401 | 403 => format!("status {status}"),
            _ => format!("status {status}: {}", value["error"]["message"].as_str().unwrap_or("")),
        });
    }
    let text: String = value["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect();
    Ok(text)
}

/// The Mermaid code of the call the model wrote, read with the tool's own parser.
fn diagram_code(text: &str) -> Result<String, String> {
    let start = text.find('{').ok_or("no JSON in the answer")?;
    let end = text.rfind('}').ok_or("no JSON in the answer")?;
    let call = osd_board::parse_call(&text[start..=end])?;
    call.blocks()
        .iter()
        .find_map(|block| match block {
            Block::Mermaid { code } => Some(code.clone()),
            _ => None,
        })
        .ok_or_else(|| "the call has no Mermaid block".to_owned())
}

/// The key, from the environment or the app's keychain item; never printed.
fn api_key() -> Result<ApiKey, String> {
    if let Ok(key) = std::env::var("OPENAI_API_KEY") {
        let key = ApiKey::new(&key);
        if !key.is_empty() {
            return Ok(key);
        }
    }
    let output = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT, "-w"])
        .output()
        .map_err(|_| "could not run /usr/bin/security".to_owned())?;
    let key = ApiKey::new(&String::from_utf8_lossy(&output.stdout));
    if !output.status.success() || key.is_empty() {
        return Err("no API key in the environment or the keychain".to_owned());
    }
    Ok(key)
}

/// The checks for pointing, closer looks, the quiz and saved notes. Offline: no model.
mod t3 {
    use osd_board::lesson::{Lesson, LessonRun, QuizTurn, Step};
    use osd_board::notes;
    use osd_board::page::PageReply;
    use osd_board::{Block, BoardCall, BoardHandle};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(5);
    /// Long enough for a step's strokes to finish drawing.
    const SETTLE: Duration = Duration::from_millis(1700);

    /// Six diagrams and the label of every node each should have.
    const DIAGRAMS: [(&str, &str, &[&str]); 6] = [
        (
            "flowchart",
            "flowchart LR\n  A[\"Render\"] --> B[\"Commit to the DOM\"]\n  B --> C[\"Browser paints\"]\n  C --> D[\"Effect runs\"]\n  D -->|deps changed| E[\"Cleanup, then effect again\"]",
            &["Render", "Commit to the DOM", "Browser paints", "Effect runs", "Cleanup, then effect again"],
        ),
        (
            "sequence",
            "sequenceDiagram\n  participant C as Client\n  participant S as Server\n  C->>S: SYN\n  S-->>C: SYN-ACK\n  C->>S: ACK",
            &["Client", "Server", "SYN", "SYN-ACK", "ACK"],
        ),
        (
            "state",
            "stateDiagram-v2\n  [*] --> Ready\n  Ready --> Running: scheduled\n  Running --> Waiting: I/O\n  Waiting --> Ready: done\n  Running --> [*]",
            &["Ready", "Running", "Waiting"],
        ),
        (
            "class",
            "classDiagram\n  class Shape {\n    +area() float\n  }\n  Shape <|-- Circle\n  Shape <|-- Square",
            &["Shape", "Circle", "Square"],
        ),
        (
            "mindmap",
            "mindmap\n  root((Machine learning))\n    Supervised\n      Regression\n      Classification\n    Unsupervised\n      Clustering",
            &["Machine learning", "Supervised", "Regression", "Classification", "Unsupervised", "Clustering"],
        ),
        (
            "er",
            "erDiagram\n  USER ||--o{ POST : writes\n  POST ||--o{ COMMENT : has",
            &["USER", "POST", "COMMENT"],
        ),
    ];

    fn call(board: BoardHandle, call: BoardCall) -> Result<PageReply, String> {
        let outcome = board.call(call, WAIT);
        outcome.reply.ok_or(outcome.text)
    }

    fn shoot(board: BoardHandle, shots: &Option<PathBuf>, name: &str) {
        let Some(folder) = shots else { return };
        let _ = std::fs::create_dir_all(folder);
        if let Err(error) = board.snapshot_png(folder.join(format!("{name}.png")), WAIT) {
            eprintln!("snapshot {name}: {error}");
        }
    }

    fn same_label(found: &str, expected: &str) -> bool {
        let fold = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        fold(found) == fold(expected)
    }

    pub fn run(board: BoardHandle, shots: &Option<PathBuf>, notes_root: &Path) -> Result<String, String> {
        let mut report = String::from("T3 CHECKS (offline, no model involved)\n\n");
        pointing(board, shots, &mut report)?;
        let lesson = sample_lesson();
        drill_and_quiz(board, shots, &lesson, &mut report)?;
        save(board, &lesson, notes_root, shots, &mut report)?;
        Ok(report)
    }

    fn pointing(board: BoardHandle, shots: &Option<PathBuf>, report: &mut String) -> Result<(), String> {
        let _ = writeln!(report, "Pointing: hit at the centre of every node of {} diagrams", DIAGRAMS.len());
        let (mut expected_total, mut found_total, mut hit_total) = (0, 0, 0);
        let mut hit_ms: Vec<f64> = Vec::new();
        for (kind, code, labels) in DIAGRAMS {
            call(board, BoardCall::Open { title: format!("Pointing: {kind}"), blocks: vec![] })?;
            let added =
                call(board, BoardCall::Add { blocks: vec![Block::Mermaid { code: code.to_owned() }] })?;
            if !added.is_ok {
                let _ = writeln!(report, "  {kind}: NOT DRAWN: {:?}", added.error);
                expected_total += labels.len();
                continue;
            }
            std::thread::sleep(SETTLE);
            let nodes = call(board, BoardCall::Nodes)?.nodes;
            let (mut found, mut hits) = (0, 0);
            let mut misses = Vec::new();
            for label in labels {
                let Some(node) = nodes.iter().find(|node| same_label(&node.label, label)) else {
                    misses.push(format!("{label}: not among the nodes"));
                    continue;
                };
                found += 1;
                let started = Instant::now();
                let reply =
                    call(board, BoardCall::Hit { x: node.x.round() as i32, y: node.y.round() as i32 })?;
                hit_ms.push(started.elapsed().as_secs_f64() * 1000.0);
                match reply.hit {
                    Some(hit) if hit.kind == "node" && same_label(&hit.label, label) && hit.step == 1 => {
                        hits += 1
                    }
                    other => misses.push(format!("{label}: hit gave {other:?}")),
                }
            }
            expected_total += labels.len();
            found_total += found;
            hit_total += hits;
            let _ = writeln!(
                report,
                "  {kind:<9} nodes listed {:>2}, expected {}, found {found}, hit by centre {hits}{}",
                nodes.len(),
                labels.len(),
                if misses.is_empty() { String::new() } else { format!(" — {}", misses.join("; ")) }
            );
            if kind == "flowchart" {
                // The chalk circle around the last node hit.
                std::thread::sleep(Duration::from_millis(700));
                shoot(board, shots, "t3-1-point-flowchart");
            }
        }
        hit_ms.sort_by(f64::total_cmp);
        let median = hit_ms.get(hit_ms.len() / 2).copied().unwrap_or(0.0);
        let _ = writeln!(
            report,
            "  TOTAL: {hit_total}/{expected_total} nodes found by their centre ({:.0}%), {found_total} listed by label; hit round trip median {median:.0} ms\n",
            if expected_total == 0 { 0.0 } else { hit_total as f64 * 100.0 / expected_total as f64 }
        );
        // Other kinds of block, and a point off the board.
        call(
            board,
            BoardCall::Open { title: "Other blocks".to_owned(), blocks: lesson_steps()[1].blocks.clone() },
        )?;
        std::thread::sleep(SETTLE);
        let far = call(board, BoardCall::Hit { x: 2, y: 2 })?;
        let _ = writeln!(
            report,
            "  A point in the corner, off the board: {}",
            osd_board::page::describe_hit(far.hit.as_ref())
        );
        Ok(())
    }

    fn lesson_steps() -> Vec<Step> {
        vec![
            Step {
                say: "First React renders your component and commits the result to the page.".to_owned(),
                blocks: vec![Block::Mermaid { code: DIAGRAMS[0].1.to_owned() }],
            },
            Step {
                say: "The effect runs after the browser paints, never during rendering.".to_owned(),
                blocks: vec![
                    Block::Code {
                        lang: Some("javascript".to_owned()),
                        text: "useEffect(() => {\n  const id = setInterval(tick, 1000);\n  return () => clearInterval(id);\n}, []);".to_owned(),
                    },
                    Block::Bullets { items: vec!["Runs after paint".to_owned(), "Cleanup before the next run".to_owned()] },
                ],
            },
            Step {
                say: "Each run costs a little, so the dependency list decides how often it happens.".to_owned(),
                blocks: vec![
                    Block::Math { tex: "\\text{runs} = 1 + \\#\\{\\text{renders where deps changed}\\}".to_owned() },
                    Block::Note { text: "Empty deps: once after mount.".to_owned() },
                ],
            },
        ]
    }

    fn sample_lesson() -> Lesson {
        Lesson {
            title: "How useEffect runs".to_owned(),
            outline: vec![
                "Render and commit".to_owned(),
                "After paint".to_owned(),
                "Dependencies".to_owned(),
            ],
            steps: lesson_steps(),
            pitfalls: vec!["Reading state in an effect with missing dependencies.".to_owned()],
            questions: vec![
                "When does an effect run?".to_owned(),
                "What does an empty dependency list do?".to_owned(),
            ],
            answers: vec![
                "After the browser paints the committed render.".to_owned(),
                "It runs once, after the first mount.".to_owned(),
            ],
        }
    }

    fn drill_and_quiz(
        board: BoardHandle,
        shots: &Option<PathBuf>,
        lesson: &Lesson,
        report: &mut String,
    ) -> Result<(), String> {
        let _ = writeln!(report, "Lesson, closer look and quiz");
        call(board, BoardCall::Open { title: lesson.title.clone(), blocks: lesson.steps[0].blocks.clone() })?;
        let mut run = LessonRun::started(lesson.clone(), false);
        for step in &lesson.steps[1..] {
            call(board, BoardCall::Add { blocks: step.blocks.clone() })?;
            run.advance();
        }
        // Back takes step 3 off and the lesson with it; next shows step 3 again.
        let back = call(board, BoardCall::Back)?;
        run.sync_to_board(back.steps);
        let again_number = run.peek_next().map(|(number, _)| number);
        call(board, BoardCall::Add { blocks: lesson.steps[2].blocks.clone() })?;
        run.advance();
        let _ = writeln!(
            report,
            "  back then next: the board kept {} steps, next re-showed step {:?}",
            back.steps, again_number
        );
        std::thread::sleep(SETTLE);
        shoot(board, shots, "t3-2-lesson");
        let before = board.contents(WAIT).ok_or("no contents")?;
        let nodes_before = call(board, BoardCall::Nodes)?.nodes.len();
        // A closer look at the node under the pointer, then back up.
        let node = call(board, BoardCall::Nodes)?.nodes.into_iter().find(|node| node.label == "Effect runs");
        let hit = match &node {
            Some(node) => {
                call(board, BoardCall::Hit { x: node.x.round() as i32, y: node.y.round() as i32 })?.hit
            }
            None => None,
        };
        let about = hit.as_ref().map_or("Effect runs".to_owned(), |hit| hit.label.clone());
        let _ = writeln!(report, "  pointed at: {}", osd_board::page::describe_hit(hit.as_ref()));
        let crumb = osd_board::drill::breadcrumb(&before.title, &about);
        let drilled = board.call(BoardCall::Drill { title: crumb.clone(), is_thinking: true }, WAIT);
        let child_step = vec![Block::Mermaid {
            code: "sequenceDiagram\n  participant R as React\n  participant B as Browser\n  R->>B: commit\n  B-->>R: painted\n  R->>R: run effect".to_owned(),
        }];
        call(board, BoardCall::Add { blocks: child_step })?;
        std::thread::sleep(SETTLE);
        shoot(board, shots, "t3-3-closer-look");
        let inside = board.contents(WAIT).ok_or("no contents")?;
        let up = board.call(BoardCall::Up, WAIT);
        std::thread::sleep(SETTLE);
        shoot(board, shots, "t3-4-back-up");
        let after = board.contents(WAIT).ok_or("no contents")?;
        let nodes_after = call(board, BoardCall::Nodes)?.nodes.len();
        let is_same = before.title == after.title
            && before.steps == after.steps
            && after.parents.is_empty()
            && up.reply.as_ref().and_then(|reply| reply.title.clone()).as_deref()
                == Some(before.title.as_str())
            && up.reply.as_ref().map(|reply| reply.steps) == Some(before.steps.len())
            && nodes_before == nodes_after;
        let _ = writeln!(
            report,
            "  drill: {} | inside: \"{}\", {} step(s), {} board(s) set aside",
            drilled.text,
            inside.title,
            inside.steps.len(),
            inside.parents.len()
        );
        let _ = writeln!(report, "  up: {}", up.text);
        let _ = writeln!(
            report,
            "  board after up identical to before: {} (title \"{}\" vs \"{}\", steps {} vs {}, page steps {:?}, nodes {nodes_before} vs {nodes_after})",
            if is_same { "YES" } else { "NO" },
            before.title,
            after.title,
            before.steps.len(),
            after.steps.len(),
            up.reply.as_ref().map(|reply| reply.steps),
        );
        // The pure stack refuses a fourth level, and the ledger agrees.
        let mut deep = 0;
        let mut refusal = String::new();
        for level in 0..4 {
            let outcome =
                board.call(BoardCall::Drill { title: format!("Level {level}"), is_thinking: false }, WAIT);
            if outcome.reply.as_ref().is_some_and(|reply| reply.is_ok) {
                deep += 1;
            } else {
                refusal = outcome.text;
            }
        }
        for _ in 0..deep {
            board.call(BoardCall::Up, WAIT);
        }
        let back_home = board.contents(WAIT).ok_or("no contents")?;
        let _ = writeln!(
            report,
            "  depth cap: {deep} levels opened, the next refused (\"{refusal}\"); after going up: \"{}\", {} steps",
            back_home.title,
            back_home.steps.len()
        );

        // The quiz: each question, then its answer.
        let mut asked = Vec::new();
        loop {
            match run.quiz_next() {
                QuizTurn::Question(number) => {
                    let question = lesson.questions[number - 1].clone();
                    let total = lesson.questions.len();
                    let shown = board.call(
                        BoardCall::Quiz { number, total, question: question.clone(), answer: None },
                        WAIT,
                    );
                    std::thread::sleep(Duration::from_millis(900));
                    let answer = lesson.answer(number - 1).map(str::to_owned);
                    let revealed = run.quiz_reveal();
                    let answered = board.call(BoardCall::Quiz { number, total, question, answer }, WAIT);
                    std::thread::sleep(Duration::from_millis(600));
                    if number == 1 {
                        shoot(board, shots, "t3-5-quiz");
                    }
                    asked.push(format!("{} / {} (revealed {:?})", shown.text, answered.text, revealed));
                }
                end => {
                    asked.push(format!("then {end:?}"));
                    break;
                }
            }
        }
        let _ = writeln!(report, "  quiz: {}\n", asked.join("; "));
        Ok(())
    }

    fn save(
        board: BoardHandle,
        lesson: &Lesson,
        root: &Path,
        shots: &Option<PathBuf>,
        report: &mut String,
    ) -> Result<(), String> {
        let _ = writeln!(report, "Saved notes");
        // A closer look left earlier is kept with the lesson.
        let run = LessonRun::started(lesson.clone(), false);
        let contents = board.contents(WAIT).ok_or("no contents")?;
        let child = notes::NotesBoard {
            title: "How useEffect runs › Effect runs".to_owned(),
            steps: vec![notes::NotesStep {
                say: Some("Zoomed in.".to_owned()),
                blocks: vec![Block::Text { text: "A closer look.".to_owned() }],
            }],
            ..notes::NotesBoard::default()
        };
        let tree = notes::notes_of(Some(&run), &contents.title, &contents.steps, vec![child]);
        let date = osd_board::save::today();
        let markdown = notes::markdown(&tree, &date);
        let started = Instant::now();
        let pdf = board.export_pdf(board.generation(), WAIT);
        let pdf_ms = started.elapsed().as_secs_f64() * 1000.0;
        let pdf = pdf.map_err(|error| format!("no PDF: {error}"))?;
        let pages = notes::pdf_page_count(&pdf);
        let saved =
            osd_board::save::save(root, &notes::folder_name(&date, &tree.title), &markdown, Some(&pdf))?;
        let written =
            std::fs::read(saved.folder.join(osd_board::save::PDF_FILE)).map(|bytes| bytes.len()).unwrap_or(0);
        let _ = writeln!(report, "  folder: {}", saved.folder.display());
        let _ = writeln!(report, "  notes.md: {} bytes, {} lines", markdown.len(), markdown.lines().count());
        let _ = writeln!(
            report,
            "  board.pdf: {written} bytes, {pages} page(s), made in {pdf_ms:.0} ms; PDF non-empty with pages: {}",
            if written > 0 && pages > 0 { "YES" } else { "NO" }
        );
        // The first page as a picture, to look at.
        if let Some(folder) = shots {
            let _ = std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", "png"])
                .arg(saved.folder.join(osd_board::save::PDF_FILE))
                .arg("--out")
                .arg(folder.join("t3-6-board-pdf.png"))
                .output();
        }
        // The board stays as it was after the PDF copy is gone.
        let still = board.contents(WAIT).ok_or("no contents")?;
        let _ = writeln!(
            report,
            "  board unchanged after the PDF: {}",
            if still == contents { "YES" } else { "NO" }
        );
        Ok(())
    }
}

/// The checks for frames with chalk marks and the tutor modes. Offline: no model.
mod t4 {
    use osd_board::frame::{self, FramePicture, Mark, MarkKind, parse_marks};
    use osd_board::page::{BlockOutcome, PageReply};
    use osd_board::{Block, BoardCall, BoardHandle};
    use osd_engine::tutor_mode::TutorMode;
    use serde_json::{Value, json};
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(5);
    /// Long enough for six marks' strokes to finish drawing.
    const SETTLE: Duration = Duration::from_millis(3200);
    const COLOURS: [&str; 5] = ["yellow", "pink", "blue", "green", "white"];

    fn call(board: BoardHandle, call: BoardCall) -> Result<(PageReply, f64), String> {
        let started = Instant::now();
        let outcome = board.call(call, WAIT);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        outcome.reply.map(|reply| (reply, ms)).ok_or(outcome.text)
    }

    fn shoot(board: BoardHandle, shots: &Option<PathBuf>, name: &str) {
        let Some(folder) = shots else { return };
        let _ = std::fs::create_dir_all(folder);
        std::thread::sleep(SETTLE);
        if let Err(error) = board.snapshot_png(folder.join(format!("{name}.png")), WAIT) {
            eprintln!("snapshot {name}: {error}");
        }
    }

    /// Six marks of `kind` spread over the frame in a three-by-two grid.
    fn six(kind: MarkKind) -> Vec<Mark> {
        let marks: Vec<Value> = (0..6)
            .map(|index| {
                let x = 0.12 + 0.3 * f64::from(index % 3);
                let y = 0.2 + 0.45 * f64::from(index / 3);
                let color = COLOURS[index as usize % COLOURS.len()];
                let text = format!("{} {}", kind.word(), index + 1);
                match kind {
                    MarkKind::Arrow => json!({"kind": "arrow", "x": x, "y": y, "x2": x + 0.15, "y2": y + 0.18, "text": text, "color": color}),
                    MarkKind::Circle => json!({"kind": "circle", "x": x + 0.08, "y": y + 0.1, "r": 0.06, "color": color}),
                    MarkKind::Box => json!({"kind": "box", "x": x, "y": y, "x2": x + 0.18, "y2": y + 0.2, "text": text, "color": color}),
                    MarkKind::Underline => json!({"kind": "underline", "x": x, "y": y + 0.15, "x2": x + 0.2, "color": color}),
                    MarkKind::Label => json!({"kind": "label", "x": x, "y": y + 0.1, "text": text, "color": color}),
                }
            })
            .collect();
        parse_marks(&Value::Array(marks)).unwrap_or_default()
    }

    pub fn run(board: BoardHandle, frame_path: &Path, shots: &Option<PathBuf>) -> Result<String, String> {
        let jpeg = std::fs::read(frame_path).map_err(|error| format!("could not read the frame: {error}"))?;
        let picture = FramePicture::from_jpeg(&jpeg).ok_or("the frame is not a JPEG of a sensible size")?;
        let mut report = String::from("T4 CHECKS (offline, no model involved)\n\n");
        let _ = writeln!(report, "Frame: {} bytes", jpeg.len());

        // The text on the frame, with boxes, as `frame` gives it to the model.
        let read = Instant::now();
        let lines = osd_capture::macos::recognize_text_lines_at(&jpeg, osd_capture::TextLevel::Accurate)
            .map_err(|error| format!("the frame's text could not be read: {error}"))?;
        let read_ms = read.elapsed().as_secs_f64() * 1000.0;
        let spots = frame::text_spots(lines.iter().filter_map(|line| {
            let found = line.top_left_box()?;
            Some((line.text.clone(), [found.x, found.y, found.width, found.height]))
        }));
        let _ = writeln!(
            report,
            "Text read: {} lines in {read_ms:.0} ms (accurate, includes first load); {} given to the model",
            lines.len(),
            spots.len()
        );
        let result = frame::frame_result("Step 1 is on the board.", &spots);
        let _ = writeln!(report, "Result for the model:\n{result}\n");

        // Six marks of each kind, each kind its own frame step on a fresh board.
        let mut all_drawn = true;
        let mut first_strokes = Vec::new();
        let _ = writeln!(report, "Six marks of each kind:");
        for kind in MarkKind::ALL {
            let marks = six(kind);
            if marks.len() != 6 {
                return Err(format!("the six {} marks did not parse", kind.word()));
            }
            let open = BoardCall::Open {
                title: format!("Frame: {}", kind.word()),
                blocks: vec![Block::Frame { picture: picture.clone(), marks }],
            };
            let (reply, round_trip) = call(board, open)?;
            let drawn = reply.marks.iter().filter(|outcome| **outcome == BlockOutcome::Drawn).count();
            let is_ok =
                reply.is_ok && reply.blocks == [BlockOutcome::Drawn] && drawn == 6 && reply.marks.len() == 6;
            all_drawn &= is_ok;
            if let Some(ms) = reply.first_stroke_ms {
                first_strokes.push(ms);
            }
            let failures: Vec<String> = reply
                .marks
                .iter()
                .enumerate()
                .filter_map(|(index, outcome)| match outcome {
                    BlockOutcome::Drawn => None,
                    other => Some(format!("mark {}: {other:?}", index + 1)),
                })
                .collect();
            let _ = writeln!(
                report,
                "  {:<9} {}/6 drawn, first stroke {}, round trip {round_trip:.0} ms{}{}",
                kind.word(),
                drawn,
                reply.first_stroke_ms.map_or_else(|| "n/a".to_owned(), |ms| format!("{ms:.0} ms")),
                if is_ok { "" } else { "  FAILED" },
                if failures.is_empty() { String::new() } else { format!(" ({})", failures.join("; ")) },
            );
            shoot(board, shots, &format!("t4-{}", kind.word()));
        }

        // Pointing at the frame's own text: a circle round the first line, a box round the
        // second, an underline under the third, then more marks onto the same frame.
        let pointed: Vec<Value> = spots
            .iter()
            .take(3)
            .enumerate()
            .map(|(index, spot)| {
                let [x, y, width, height] = spot.bounds;
                match index {
                    0 => json!({"kind": "circle", "x": x + width / 2.0, "y": y + height / 2.0, "r": (width / 2.0 + 0.01).clamp(0.01, 0.5), "color": "pink"}),
                    1 => json!({"kind": "box", "x": (x - 0.005).max(0.0), "y": (y - 0.005).max(0.0), "x2": (x + width + 0.005).min(1.0), "y2": (y + height + 0.005).min(1.0), "color": "blue"}),
                    _ => json!({"kind": "underline", "x": x, "y": (y + height + 0.004).min(1.0), "x2": (x + width).min(1.0), "color": "green"}),
                }
            })
            .collect();
        let pointed =
            parse_marks(&Value::Array(pointed)).map_err(|error| format!("pointing marks: {error}"))?;
        let count = pointed.len();
        let (reply, _) = call(
            board,
            BoardCall::Open {
                title: "Frame: pointing at its text".to_owned(),
                blocks: vec![Block::Frame { picture: picture.clone(), marks: pointed }],
            },
        )?;
        let pointing_ok =
            reply.marks.len() == count && reply.marks.iter().all(|outcome| *outcome == BlockOutcome::Drawn);
        let more = parse_marks(&json!([
            {"kind": "arrow", "x": 0.15, "y": 0.62, "x2": 0.19, "y2": 0.5, "text": "the inputs", "color": "yellow"},
            {"kind": "label", "x": 0.5, "y": 0.95, "text": "<b>not markup</b>", "color": "white"},
        ]))
        .map_err(|error| format!("more marks: {error}"))?;
        let (onto, onto_ms) = call(board, BoardCall::Mark { marks: more })?;
        let onto_ok = onto.is_ok
            && onto.marks.len() == 2
            && onto.marks.iter().all(|outcome| *outcome == BlockOutcome::Drawn);
        let _ = writeln!(
            report,
            "\nPointing at the first {count} text lines: {}; two more marks onto the same frame: {} ({onto_ms:.0} ms round trip, first stroke {})",
            if pointing_ok { "all drawn" } else { "FAILED" },
            if onto_ok { "drawn" } else { "FAILED" },
            onto.first_stroke_ms.map_or_else(|| "n/a".to_owned(), |ms| format!("{ms:.0} ms")),
        );
        shoot(board, shots, "t4-pointing");

        // Refusals: what the model could send wrong never reaches the page.
        let refusals = [
            json!([{"kind": "circle", "x": 1.5, "y": 0.5, "r": 0.1}]),
            json!([{"kind": "label", "x": 0.5, "y": 0.5, "text": "x".repeat(61)}]),
            json!([{"kind": "box", "x": 0.1, "y": 0.1, "x2": 0.4, "y2": 0.4, "color": "red"}]),
            json!([{"kind": "arrow", "x": 0.1, "y": 0.1}]),
            json!(vec![json!({"kind": "label", "x": 0.5, "y": 0.5, "text": "a"}); 13]),
        ];
        let refused = refusals.iter().filter(|marks| parse_marks(marks).is_err()).count();
        let _ = writeln!(report, "Bad marks refused before the page: {refused}/{}", refusals.len());

        // The instructions each tutor mode gives.
        let notes: Vec<String> =
            TutorMode::ALL.into_iter().map(osd_engine::instructions::tutor_note).collect();
        let are_distinct = notes[0] != notes[1] && notes[1] != notes[2] && notes[0] != notes[2];
        let says = [
            notes[0].contains("do not call `explain`"),
            notes[1].contains("offer in one short sentence") && notes[1].contains("only if they agree"),
            notes[2].contains("call `explain` straight away"),
        ];
        let modes_ok = are_distinct && says.iter().all(|ok| *ok);
        let _ = writeln!(
            report,
            "\nTutor mode instructions: {}",
            if modes_ok { "each mode says its own thing" } else { "FAILED" }
        );
        for (mode, note) in TutorMode::ALL.into_iter().zip(&notes) {
            let _ = writeln!(report, "  {}: {}", mode.word(), note.trim().replace('\n', " | "));
        }

        first_strokes.sort_by(f64::total_cmp);
        let median = first_strokes.get(first_strokes.len() / 2).copied();
        let _ = writeln!(
            report,
            "\nSUMMARY: marks all drawn {}, pointing {}, onto {}, refusals {refused}/{}, modes {}; first stroke median {} (min {}, max {})",
            all_drawn,
            pointing_ok,
            onto_ok,
            refusals.len(),
            modes_ok,
            median.map_or_else(|| "n/a".to_owned(), |ms| format!("{ms:.0} ms")),
            first_strokes.first().map_or_else(|| "n/a".to_owned(), |ms| format!("{ms:.0} ms")),
            first_strokes.last().map_or_else(|| "n/a".to_owned(), |ms| format!("{ms:.0} ms")),
        );
        if !(all_drawn && pointing_ok && onto_ok && refused == refusals.len() && modes_ok) {
            eprintln!("{report}");
            return Err("a T4 check failed".to_owned());
        }
        Ok(report)
    }
}
