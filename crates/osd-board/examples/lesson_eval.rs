//! Measures `explain`: ten technical concepts as they would appear in a paused video go to
//! the real lesson planner; each lesson is drawn on a board kept far off every screen, and
//! graded by a second, stricter model call. The grades are a model's, not a person's.
//!
//! Usage: `cargo run -p osd-board --example lesson_eval -- [--dir DIR] [--out FILE]`.
//! Spends tokens. The key comes from `OPENAI_API_KEY` or the keychain item the app uses and
//! is never printed. `OSD_EVAL_MODEL` and `OSD_EVAL_EFFORT` pick the planner (default: the
//! app's), `OSD_GRADER_MODEL` the grader (default: the planner's model at medium effort).
//!
//! What it times: the planner call (request to answer), and the time from the call to step 1
//! drawn on the board (thinking board, planner, check, render, first painted frame). In the
//! app, reading the screen (accessibility, capture, Vision) comes before the planner; the
//! Vision part is timed here on each step-1 picture.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use osd_board::layout::Rect;
use osd_board::lesson::{self, Depth, ExplainArgs, Lesson, ScreenContext, VideoContext};
use osd_board::page::BlockOutcome;
use osd_board::{BoardCall, BoardHandle, LessonStage, Outcome, Placement};
use osd_engine::locate::LocateClient;
use osd_engine::realtime::ApiKey;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const KEYCHAIN_SERVICE: &str = "com.aiagent.apikey.openai";
const KEYCHAIN_ACCOUNT: &str = "default";
const CALL_WAIT: Duration = Duration::from_secs(5);
/// Long enough for a step's draw-on animation to finish before a snapshot.
const ANIMATION_WAIT: Duration = Duration::from_millis(3000);

/// One concept as it would be met in a paused video: our own made-up material.
struct Fixture {
    topic: &'static str,
    video_title: &'static str,
    time_s: f64,
    duration_s: f64,
    transcript: &'static str,
    screen_text: &'static str,
    depth: Depth,
}

const FIXTURES: [Fixture; 10] = [
    Fixture {
        topic: "backpropagation, how the network learns its weights",
        video_title: "Neural networks from scratch, part 3: learning",
        time_s: 754.0,
        duration_s: 1980.0,
        transcript: "[12:10] so we have the loss at the very end of the network\n[12:16] and now we want to know how much each weight contributed to it\n[12:22] we go backwards layer by layer\n[12:27] multiplying the local derivatives as we go\n[12:33] this is just the chain rule applied over and over",
        screen_text: "Backward pass\ndL/dw1 = dL/dy * dy/dh * dh/dw1\nw <- w - lr * dL/dw",
        depth: Depth::Normal,
    },
    Fixture {
        topic: "TCP congestion control, why the speed drops after a loss",
        video_title: "Computer Networks Lecture 14 - TCP Congestion Control",
        time_s: 1312.0,
        duration_s: 3105.0,
        transcript: "[21:40] the sender keeps a congestion window\n[21:45] in slow start it doubles every round trip\n[21:51] until it hits the threshold, then it grows by one segment\n[21:58] when three duplicate acks arrive we treat it as a loss\n[22:04] and the window is cut in half",
        screen_text: "cwnd vs time\nslow start\ncongestion avoidance\nssthresh\n3 dup ACKs -> cwnd = cwnd/2",
        depth: Depth::Normal,
    },
    Fixture {
        topic: "the Big-O of quicksort, average versus worst case",
        video_title: "Quicksort in 10 minutes",
        time_s: 402.0,
        duration_s: 611.0,
        transcript: "[6:30] on average the pivot lands somewhere near the middle\n[6:35] so we split the problem in two each time\n[6:40] that gives us log n levels\n[6:44] but if the array is already sorted and we pick the first element\n[6:49] every split is lopsided",
        screen_text: "T(n) = 2T(n/2) + O(n)\nAverage: O(n log n)\nWorst: O(n^2)",
        depth: Depth::Quick,
    },
    Fixture {
        topic: "React useEffect and its dependency array",
        video_title: "React Hooks Crash Course",
        time_s: 1045.0,
        duration_s: 2700.0,
        transcript: "[17:10] the effect runs after the component renders\n[17:15] the second argument tells React when to run it again\n[17:20] an empty array means only once after the first render\n[17:26] and if you return a function, that's your cleanup",
        screen_text: "useEffect(() => {\n  const id = setInterval(tick, 1000);\n  return () => clearInterval(id);\n}, []);",
        depth: Depth::Normal,
    },
    Fixture {
        topic: "Kubernetes pods versus deployments",
        video_title: "Kubernetes for Beginners - Full Course",
        time_s: 2210.0,
        duration_s: 7320.0,
        transcript: "[36:30] a pod is the smallest thing Kubernetes runs\n[36:35] usually one container, sometimes a few that share a network\n[36:41] but you almost never create pods yourself\n[36:46] a deployment says I want three of these\n[36:50] and keeps that true when a pod dies",
        screen_text: "kind: Deployment\nspec:\n  replicas: 3\n  template:\n    spec:\n      containers:\n      - name: web\n        image: nginx:1.27",
        depth: Depth::Normal,
    },
    Fixture {
        topic: "the Fourier transform, intuitively",
        video_title: "But what is the Fourier transform? An intuition",
        time_s: 512.0,
        duration_s: 1250.0,
        transcript: "[8:20] imagine winding the signal around a circle\n[8:25] at some winding frequency\n[8:29] and tracking the centre of mass of the drawing\n[8:34] when the winding frequency matches a frequency in the signal\n[8:39] the centre of mass jumps away from the origin",
        screen_text: "f^(ξ) = ∫ f(t) e^{-2πiξt} dt\nwinding frequency: 3 cycles/s",
        depth: Depth::Deep,
    },
    Fixture {
        topic: "the CAP theorem",
        video_title: "System Design Interview: CAP Theorem Explained",
        time_s: 233.0,
        duration_s: 840.0,
        transcript: "[3:40] when the network splits your nodes into two groups\n[3:45] you have to choose\n[3:47] either refuse some requests to stay consistent\n[3:52] or answer them and risk returning stale data",
        screen_text: "Consistency\nAvailability\nPartition tolerance\nPick 2? (not really)",
        depth: Depth::Quick,
    },
    Fixture {
        topic: "public-key cryptography, how two strangers share a secret",
        video_title: "Public Key Cryptography - Computerphile style explainer",
        time_s: 365.0,
        duration_s: 905.0,
        transcript: "[5:50] anyone can use your public key to lock a message\n[5:55] but only your private key can open it\n[6:00] and for signatures it goes the other way round\n[6:05] you sign with the private key and everyone checks with the public one",
        screen_text: "Alice --(Bob's public key)--> ciphertext --> Bob (private key)\nRSA: c = m^e mod n",
        depth: Depth::Normal,
    },
    Fixture {
        topic: "SQL joins, inner versus left join",
        video_title: "SQL Joins Explained | Inner, Left, Right, Full",
        time_s: 290.0,
        duration_s: 780.0,
        transcript: "[4:35] the inner join only keeps rows that match on both sides\n[4:41] the left join keeps every row from the left table\n[4:46] and fills in nulls where there's no match on the right",
        screen_text: "SELECT c.name, o.total\nFROM customers c\nLEFT JOIN orders o ON o.customer_id = c.id;",
        depth: Depth::Normal,
    },
    Fixture {
        topic: "attention in transformers, what queries, keys and values do",
        video_title: "Attention in transformers, visually explained",
        time_s: 931.0,
        duration_s: 1560.0,
        transcript: "[15:15] each token asks a question, that's its query\n[15:20] every other token offers a key\n[15:24] the dot product says how well they match\n[15:29] softmax turns those scores into weights\n[15:34] and we take a weighted sum of the values",
        screen_text: "Attention(Q, K, V) = softmax(QK^T / sqrt(d_k)) V",
        depth: Depth::Deep,
    },
];

/// The grader's standing instructions: stricter than the planner's, and told to look for faults.
const GRADER_INSTRUCTIONS: &str = "You are a strict reviewer of short spoken lessons for a technical audience. \
    You get the request (topic and the video material it came from) and a lesson: steps each with a spoken line \
    (`say`) and chalkboard blocks (Mermaid diagrams, LaTeX, code, lists, notes), plus common mistakes and check \
    questions. Grade it as an expert teacher would, looking for faults first.\n\
    - accuracy (1-5): 5 only if every statement, formula, diagram and code line is correct; any factual error is at most 2; \
    a misleading simplification is at most 3.\n\
    - clarity (1-5): is it a good order, plain language, one idea per step, the right depth for the request; \
    5 only if a newcomer could follow it by ear.\n\
    - board_usefulness (1-5): do the blocks show the idea (a fitting diagram, the key formula, a small example) rather \
    than repeat the words; 5 only if each step's board adds something.\n\
    List the concrete issues you found, shortest first; an empty list only if you found none. Grade the lesson, not \
    the material it came from.";

struct Options {
    dir: PathBuf,
    out: PathBuf,
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let mut options = Options { dir: PathBuf::from("lesson-eval"), out: PathBuf::from("lesson-eval.txt") };
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--dir" => options.dir = arguments.next().map(PathBuf::from).unwrap_or(options.dir),
            "--out" => options.out = arguments.next().map(PathBuf::from).unwrap_or(options.out),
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
                eprintln!("lesson_eval: {error}");
                1
            }
        };
        std::process::exit(code);
    });
    app.run();
}

/// One lesson's run.
struct Trial {
    topic: &'static str,
    depth: Depth,
    planner_ms: f64,
    /// When step 1 was complete in the streamed answer, from the request.
    early_ms: Option<f64>,
    step_one_ms: Option<f64>,
    first_stroke_ms: Option<f64>,
    lesson: Result<Lesson, String>,
    repairs: Vec<String>,
    /// Blocks drawn as written on their first send, and blocks sent.
    blocks_first_try: usize,
    blocks_sent: usize,
    /// Why a block did not draw the first time.
    render_problems: Vec<String>,
    ocr_ms: Option<f64>,
    ocr_found_title: Option<bool>,
    grade: Option<Result<Value, String>>,
}

fn run(board: BoardHandle, options: &Options) -> Result<(), String> {
    std::fs::create_dir_all(&options.dir)
        .map_err(|error| format!("could not make {}: {error}", options.dir.display()))?;
    let loading = Instant::now();
    while !board.is_ready() {
        if loading.elapsed() > Duration::from_secs(20) {
            return Err("the board page did not load in 20 s".to_owned());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let key = api_key()?;
    let model = std::env::var("OSD_EVAL_MODEL").unwrap_or_else(|_| lesson::DEFAULT_PLANNER_MODEL.to_owned());
    let effort =
        std::env::var("OSD_EVAL_EFFORT").unwrap_or_else(|_| lesson::DEFAULT_PLANNER_EFFORT.to_owned());
    let effort = Some(effort).filter(|effort| effort != "default");
    let grader_model = std::env::var("OSD_GRADER_MODEL").unwrap_or_else(|_| model.clone());
    let client = LocateClient::new();
    let mut trials = Vec::new();
    let mut pin: Option<Vec<u8>> = None;
    for (index, fixture) in FIXTURES.iter().enumerate() {
        eprintln!("{}/{}: {}", index + 1, FIXTURES.len(), fixture.topic);
        let trial =
            teach(board, &client, &key, &model, effort.as_deref(), fixture, index, &mut pin, &options.dir);
        trials.push(trial);
    }
    // Graded together, after the timings, so grading cannot slow the planner down.
    let grades: Vec<Option<Result<Value, String>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = trials
            .iter()
            .zip(FIXTURES.iter())
            .map(|(trial, fixture)| {
                let (client, key, grader_model) = (&client, &key, &grader_model);
                scope.spawn(move || {
                    trial.lesson.as_ref().ok().map(|lesson| grade(client, key, grader_model, fixture, lesson))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_else(|_| Some(Err("the grader thread failed".to_owned()))))
            .collect()
    });
    for (trial, grade) in trials.iter_mut().zip(grades) {
        trial.grade = grade;
    }
    let report = summary(&trials, &model, effort.as_deref(), &grader_model, &options.dir);
    std::fs::write(&options.out, &report).map_err(|error| format!("could not write the report: {error}"))?;
    eprintln!("{report}");
    Ok(())
}

fn context_of(fixture: &Fixture) -> ScreenContext {
    ScreenContext {
        app: Some("Google Chrome".to_owned()),
        window_title: Some(format!("{} - YouTube", fixture.video_title)),
        video: Some(VideoContext {
            title: Some(fixture.video_title.to_owned()),
            time_s: Some(fixture.time_s),
            duration_s: Some(fixture.duration_s),
        }),
        transcript: Some(fixture.transcript.to_owned()),
        screen_text: Some(fixture.screen_text.to_owned()),
    }
}

/// Where the video would be: even lessons a small player, odd ones a full-screen video, so
/// both placements are drawn.
fn video_rect(index: usize) -> Rect {
    if index.is_multiple_of(2) {
        Rect { x: 24.0, y: 140.0, width: 640.0, height: 360.0 }
    } else {
        Rect { x: 0.0, y: 0.0, width: 1512.0, height: 850.0 }
    }
}

#[expect(clippy::too_many_arguments, reason = "an example's plain arguments read best here")]
fn teach(
    board: BoardHandle,
    client: &LocateClient,
    key: &ApiKey,
    model: &str,
    effort: Option<&str>,
    fixture: &Fixture,
    index: usize,
    pin: &mut Option<Vec<u8>>,
    dir: &Path,
) -> Trial {
    let args = ExplainArgs {
        topic: fixture.topic.to_owned(),
        depth: fixture.depth,
        use_screen: true,
        about: None,
        parent_title: None,
    };
    let context = context_of(fixture);
    let mut trial = Trial {
        topic: fixture.topic,
        depth: fixture.depth,
        planner_ms: 0.0,
        early_ms: None,
        step_one_ms: None,
        first_stroke_ms: None,
        lesson: Err("not planned".to_owned()),
        repairs: Vec::new(),
        blocks_first_try: 0,
        blocks_sent: 0,
        render_problems: Vec::new(),
        ocr_ms: None,
        ocr_found_title: None,
        grade: None,
    };
    let started = Instant::now();
    let stage = LessonStage { video: Some(video_rect(index)), pin_jpeg: pin.clone(), is_thinking: false };
    let thinking = LessonStage { is_thinking: true, ..stage.clone() };
    let title = lesson::thinking_title(fixture.topic);
    board.call_staged(
        BoardCall::Open { title, blocks: vec![] },
        Some(thinking),
        board.generation(),
        CALL_WAIT,
    );
    let request = lesson::planner_request(model, effort, &args, &context, None);
    let asked = Instant::now();
    // Streamed as the app streams it: step 1 is drawn as soon as its object is complete,
    // while the rest of the lesson is still being written.
    let (sender, receiver) = std::sync::mpsc::channel::<lesson::EarlyStart>();
    let (answer, step_one) = std::thread::scope(|scope| {
        let planner = scope.spawn(|| {
            let mut text = String::new();
            let mut has_started = false;
            let mut on_text = |delta: &str| {
                text.push_str(delta);
                if !has_started
                    && delta.contains('}')
                    && let Some(start) = lesson::early_start(&text, &args)
                {
                    has_started = true;
                    let _ = sender.send(start);
                }
            };
            let answer = client.respond_streaming(key, request, &mut on_text, &|_| {});
            drop(on_text);
            drop(sender);
            (answer, asked.elapsed().as_secs_f64() * 1000.0)
        });
        let step_one = receiver.recv().ok().inspect(|start| {
            trial.early_ms = Some(asked.elapsed().as_secs_f64() * 1000.0);
            let lesson = &start.lesson;
            let first =
                BoardCall::Open { title: lesson.title.clone(), blocks: lesson.steps[0].blocks.clone() };
            let outcome = draw(board, first, Some(stage.clone()), &mut trial, 1);
            trial.step_one_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
            trial.first_stroke_ms = outcome.reply.as_ref().and_then(|reply| reply.first_stroke_ms);
        });
        let (answer, planner_ms) =
            planner.join().unwrap_or((Err(osd_engine::locate::LocateError::Unreadable), 0.0));
        trial.planner_ms = planner_ms;
        (answer, step_one)
    });
    let name = format!("lesson-{:02}", index + 1);
    let text = match answer {
        Ok(body) => osd_engine::locate::output_text(&body),
        Err(error) => {
            trial.lesson = Err(format!("planner: {error}"));
            return trial;
        }
    };
    let _ = std::fs::write(dir.join(format!("{name}-raw.json")), &text);
    let checked = match lesson::parse_lesson(&text, &args) {
        Ok(checked) => checked,
        Err(error) => {
            trial.lesson = Err(error);
            return trial;
        }
    };
    trial.repairs = checked.repairs;
    let lesson = checked.lesson;
    if step_one.is_none() {
        // The stream never gave a whole first step early: draw it from the full answer.
        let first = BoardCall::Open { title: lesson.title.clone(), blocks: lesson.steps[0].blocks.clone() };
        let outcome = draw(board, first, Some(stage), &mut trial, 1);
        trial.step_one_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
        trial.first_stroke_ms = outcome.reply.as_ref().and_then(|reply| reply.first_stroke_ms);
    }
    std::thread::sleep(ANIMATION_WAIT);
    let shot = dir.join(format!("{name}-step1.png"));
    match board.snapshot_png(shot.clone(), CALL_WAIT) {
        Ok(()) => {
            read_back(&shot, &lesson.title, &mut trial);
            if pin.is_none() {
                *pin = jpeg_of(&shot, dir);
            }
        }
        Err(error) => eprintln!("snapshot {}: {error}", shot.display()),
    }
    for (step_index, step) in lesson.steps.iter().enumerate().skip(1) {
        draw(board, BoardCall::Add { blocks: step.blocks.clone() }, None, &mut trial, step_index + 1);
    }
    std::thread::sleep(ANIMATION_WAIT);
    let _ = board.snapshot_png(dir.join(format!("{name}-last.png")), CALL_WAIT);
    let saved = json!({
        "topic": fixture.topic,
        "depth": fixture.depth.word(),
        "lesson": lesson::lesson_json(&lesson),
        "repairs": trial.repairs,
        "render_problems": trial.render_problems,
    });
    let _ = std::fs::write(
        dir.join(format!("{name}.json")),
        serde_json::to_string_pretty(&saved).unwrap_or_default(),
    );
    trial.lesson = Ok(lesson);
    trial
}

/// Draws a planned step as the app does: a refused diagram is sent again at once, which
/// shows it as a list. Counts the blocks that drew the first time.
fn draw(
    board: BoardHandle,
    call: BoardCall,
    stage: Option<LessonStage>,
    trial: &mut Trial,
    step: usize,
) -> Outcome {
    let outcome = board.call_staged(call.clone(), stage.clone(), board.generation(), CALL_WAIT);
    let blocks = call.blocks();
    trial.blocks_sent += blocks.len();
    let Some(reply) = &outcome.reply else {
        trial.render_problems.push(format!("step {step}: no answer: {}", outcome.text));
        return outcome;
    };
    let mut is_refused = false;
    for (index, result) in reply.blocks.iter().enumerate() {
        let kind = blocks.get(index).map_or("block", |block| block.kind());
        match result {
            BlockOutcome::Drawn => trial.blocks_first_try += 1,
            BlockOutcome::Failed(error) => {
                is_refused = true;
                trial.render_problems.push(format!("step {step} {kind}: refused: {error}"));
            }
            BlockOutcome::FellBack(error) => {
                trial.render_problems.push(format!("step {step} {kind}: fell back: {error}"))
            }
        }
    }
    if is_refused { board.call_staged(call, stage, board.generation(), CALL_WAIT) } else { outcome }
}

/// Reads the step-1 picture back with Vision: a check of the text recognition the app uses
/// on paused frames, and of the title being legible on the board.
fn read_back(shot: &Path, title: &str, trial: &mut Trial) {
    let Ok(png) = std::fs::read(shot) else { return };
    let started = Instant::now();
    match osd_capture::macos::recognize_text(&png) {
        Ok(lines) => {
            trial.ocr_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
            let read = lines.join(" ").to_lowercase();
            let words: Vec<String> = title
                .split_whitespace()
                .map(|word| word.to_lowercase())
                .filter(|word| word.len() > 3)
                .collect();
            let found = words
                .iter()
                .filter(|word| read.contains(word.trim_matches(|c: char| !c.is_alphanumeric())))
                .count();
            trial.ocr_found_title = Some(words.is_empty() || found * 2 >= words.len());
        }
        Err(error) => eprintln!("text recognition on {}: {error}", shot.display()),
    }
}

/// A small JPEG of the first lesson's picture, to stand in for a paused frame on the rest.
fn jpeg_of(png: &Path, dir: &Path) -> Option<Vec<u8>> {
    let jpeg = dir.join("pin.jpg");
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg", "-s", "formatOptions", "70", "-Z", "640"])
        .arg(png)
        .arg("--out")
        .arg(&jpeg)
        .output()
        .ok()?;
    if !status.status.success() {
        return None;
    }
    std::fs::read(jpeg).ok()
}

fn grade(
    client: &LocateClient,
    key: &ApiKey,
    model: &str,
    fixture: &Fixture,
    lesson: &Lesson,
) -> Result<Value, String> {
    let request = format!(
        "Request: explain \"{}\" ({} depth).\nVideo: \"{}\" paused at {}.\nTranscript near that moment:\n{}\nText on the frame:\n{}\n\nLesson:\n{}",
        fixture.topic,
        fixture.depth.word(),
        fixture.video_title,
        lesson::clock(fixture.time_s),
        fixture.transcript,
        fixture.screen_text,
        serde_json::to_string_pretty(&lesson::lesson_json(lesson)).unwrap_or_default(),
    );
    let score = json!({ "type": "integer" });
    let body = json!({
        "model": model,
        "store": false,
        "reasoning": { "effort": "medium" },
        "instructions": GRADER_INSTRUCTIONS,
        "input": [{ "role": "user", "content": request }],
        "text": { "format": { "type": "json_schema", "name": "grade", "strict": true, "schema": {
            "type": "object",
            "properties": {
                "accuracy": score, "clarity": score, "board_usefulness": score,
                "issues": { "type": "array", "items": { "type": "string" } },
            },
            "required": ["accuracy", "clarity", "board_usefulness", "issues"],
            "additionalProperties": false,
        } } },
    });
    let answer = client.respond(key, body, &|_| {}).map_err(|error| error.to_string())?;
    serde_json::from_str(&osd_engine::locate::output_text(&answer))
        .map_err(|_| "the grade is not JSON".to_owned())
}

fn summary(trials: &[Trial], model: &str, effort: Option<&str>, grader: &str, dir: &Path) -> String {
    let mut planner: Vec<f64> = trials.iter().map(|trial| trial.planner_ms).collect();
    let mut step_one: Vec<f64> = trials.iter().filter_map(|trial| trial.step_one_ms).collect();
    let mut strokes: Vec<f64> = trials.iter().filter_map(|trial| trial.first_stroke_ms).collect();
    let mut ocr: Vec<f64> = trials.iter().filter_map(|trial| trial.ocr_ms).collect();
    let mut early: Vec<f64> = trials.iter().filter_map(|trial| trial.early_ms).collect();
    for values in [&mut planner, &mut step_one, &mut strokes, &mut ocr, &mut early] {
        values.sort_by(f64::total_cmp);
    }
    let sent: usize = trials.iter().map(|trial| trial.blocks_sent).sum();
    let first_try: usize = trials.iter().map(|trial| trial.blocks_first_try).sum();
    let planned = trials.iter().filter(|trial| trial.lesson.is_ok()).count();
    let under_four = step_one.iter().filter(|ms| **ms < 4000.0).count();
    let mut text = format!(
        "LESSON EVAL: {} concepts, planner {model} (effort {}), grader {grader} (effort medium)\n",
        trials.len(),
        effort.unwrap_or("default")
    );
    let _ = writeln!(text, "Lessons planned and drawable: {planned}/{}", trials.len());
    let _ = writeln!(
        text,
        "Planner latency (request to answer): p50 {} ms, p90 {} ms, max {} ms",
        q(&planner, 0.5),
        q(&planner, 0.9),
        q(&planner, 1.0)
    );
    let _ = writeln!(
        text,
        "Planner, request to step 1 complete in the stream: p50 {} ms, p90 {} ms, max {} ms; early on {}/{}",
        q(&early, 0.5),
        q(&early, 0.9),
        q(&early, 1.0),
        early.len(),
        trials.len()
    );
    let _ = writeln!(
        text,
        "Call to step 1 drawn (thinking board, planner, checks, render, first frame): p50 {} ms, p90 {} ms, max {} ms; under 4 s: {under_four}/{}",
        q(&step_one, 0.5),
        q(&step_one, 0.9),
        q(&step_one, 1.0),
        step_one.len()
    );
    let _ = writeln!(
        text,
        "Step 1 render (page clock, message to first frame): p50 {} ms, p90 {} ms",
        q(&strokes, 0.5),
        q(&strokes, 0.9)
    );
    let _ = writeln!(
        text,
        "Blocks drawn as written on the first try: {first_try}/{sent} ({:.0}%)",
        if sent == 0 { 0.0 } else { first_try as f64 * 100.0 / sent as f64 }
    );
    let _ = writeln!(
        text,
        "Vision text recognition on a step-1 picture (stand-in for a paused frame): p50 {} ms, p90 {} ms; title read back on {}/{}",
        q(&ocr, 0.5),
        q(&ocr, 0.9),
        trials.iter().filter(|trial| trial.ocr_found_title == Some(true)).count(),
        trials.iter().filter(|trial| trial.ocr_found_title.is_some()).count()
    );
    let grades: Vec<&Value> = trials.iter().filter_map(|trial| trial.grade.as_ref()?.as_ref().ok()).collect();
    let mean = |key: &str| {
        let values: Vec<f64> = grades.iter().filter_map(|grade| grade[key].as_f64()).collect();
        if values.is_empty() { 0.0 } else { values.iter().sum::<f64>() / values.len() as f64 }
    };
    let _ = writeln!(
        text,
        "MODEL-GRADED rubric (1-5, a second model call with a strict reviewer prompt; not a person's grade): accuracy {:.1}, clarity {:.1}, board usefulness {:.1}, over {} lessons",
        mean("accuracy"),
        mean("clarity"),
        mean("board_usefulness"),
        grades.len()
    );
    let _ = writeln!(
        text,
        "Files: {} (lesson-NN.json, lesson-NN-step1.png, lesson-NN-last.png)\n",
        dir.display()
    );
    for (index, trial) in trials.iter().enumerate() {
        let _ = write!(text, "{:>2}. {} [{}]", index + 1, trial.topic, trial.depth.word());
        match &trial.lesson {
            Ok(lesson) => {
                let _ = writeln!(
                    text,
                    " \"{}\": {} steps; planner {:.0} ms (step 1 in the stream at {} ms), step 1 at {} ms; blocks first try {}",
                    lesson.title,
                    lesson.steps.len(),
                    trial.planner_ms,
                    trial.early_ms.map_or("-".to_owned(), |ms| format!("{ms:.0}")),
                    trial.step_one_ms.map_or("-".to_owned(), |ms| format!("{ms:.0}")),
                    if trial.render_problems.is_empty() {
                        "all".to_owned()
                    } else {
                        format!("not all: {}", trial.render_problems.join("; "))
                    },
                );
            }
            Err(error) => {
                let _ = writeln!(text, " FAILED after {:.0} ms: {error}", trial.planner_ms);
            }
        }
        if !trial.repairs.is_empty() {
            let _ = writeln!(text, "    repairs: {}", trial.repairs.join("; "));
        }
        match &trial.grade {
            Some(Ok(grade)) => {
                let issues: Vec<&str> =
                    grade["issues"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let _ = writeln!(
                    text,
                    "    model grade: accuracy {}, clarity {}, board {}; issues: {}",
                    grade["accuracy"],
                    grade["clarity"],
                    grade["board_usefulness"],
                    if issues.is_empty() { "none".to_owned() } else { issues.join(" | ") }
                );
            }
            Some(Err(error)) => {
                let _ = writeln!(text, "    model grade: failed: {error}");
            }
            None => {}
        }
    }
    text
}

/// The `q` quantile of sorted values (nearest rank), or `-` when there are none.
fn q(sorted: &[f64], q: f64) -> String {
    if sorted.is_empty() {
        return "-".to_owned();
    }
    let rank = ((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    format!("{:.0}", sorted[rank - 1])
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
