//! Connects to the realtime service, sends one typed request with an optional picture, and
//! prints what comes back. A quick way to check the key, the model name and the protocol.
//!
//! Usage: OPENAI_API_KEY=... cargo run -p osd-engine --example probe -- "request" [picture.jpg]

use osd_engine::protocol::SessionSettings;
use osd_engine::realtime::{ApiKey, RealtimeConfig, run};
use osd_engine::{EngineEvent, EngineInput, instructions};
use std::time::Duration;
use tokio::sync::mpsc::unbounded_channel;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let request = arguments.next().unwrap_or_else(|| "Say hello in five words.".to_owned());
    let picture = arguments.next().map(std::fs::read).transpose()?;
    let config = RealtimeConfig {
        api_key: ApiKey::new(&std::env::var("OPENAI_API_KEY")?),
        model: std::env::var("OSD_MODEL").unwrap_or_else(|_| "gpt-realtime-2.1".to_owned()),
        settings: SessionSettings {
            instructions: instructions::build(1280, 828, false),
            voice: "marin".to_owned(),
            language: osd_engine::language::Language::English,
            tools: Vec::new(),
            is_text_only: false,
        },
        max_session: None,
    };
    let (inputs, engine_inputs) = unbounded_channel();
    let (engine_events, mut events) = unbounded_channel();
    let session = tokio::spawn(run(config, engine_inputs, engine_events));

    let mut audio_samples = 0_usize;
    let deadline = tokio::time::sleep(Duration::from_secs(40));
    tokio::pin!(deadline);
    loop {
        let event = tokio::select! {
            event = events.recv() => match event { Some(event) => event, None => break },
            () = &mut deadline => { eprintln!("timed out"); break }
        };
        match event {
            EngineEvent::Ready => {
                eprintln!("ready");
                if let Some(jpeg) = picture.clone() {
                    inputs.send(EngineInput::Picture(jpeg))?;
                }
                inputs.send(EngineInput::Text(request.clone()))?;
            }
            EngineEvent::Audio(samples) => audio_samples += samples.len(),
            EngineEvent::AssistantText(text) => eprint!("{text}"),
            EngineEvent::CommandLine { line, .. } => eprintln!("\ncommand: {line}"),
            EngineEvent::CallFinished { call_id, .. } => {
                eprintln!("call finished");
                let report = "All commands ran. No new picture in this probe; reply briefly.".to_owned();
                inputs.send(EngineInput::CallResult {
                    call_id,
                    report,
                    watch_frames: Vec::new(),
                    picture: None,
                    zoom: None,
                    should_reply: true,
                })?;
            }
            EngineEvent::ResponseDone { status, .. } => {
                eprintln!("\nreply {status}; {audio_samples} audio samples so far");
                if status != "completed" || audio_samples > 0 {
                    break;
                }
            }
            EngineEvent::Error(message) => eprintln!("\nservice error: {message}"),
            other => eprintln!("{other:?}"),
        }
    }
    drop(inputs);
    session.await??;
    Ok(())
}
