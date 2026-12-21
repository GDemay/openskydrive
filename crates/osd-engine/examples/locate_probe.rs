//! Times the lookup behind `find` on a picture file, to compare settings.
//!
//! Usage: `OPENAI_API_KEY=... cargo run --example locate_probe -- PICTURE.jpg WIDTH HEIGHT "TARGET; TARGET"`.
//! `OSD_LOCATOR_MODEL` names the model and `OSD_PROBE_RUNS` the number of lookups.

use osd_engine::locate::{LocateClient, targets};
use osd_engine::realtime::ApiKey;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [path, width, height, wanted] = arguments.as_slice() else {
        return Err("usage: locate_probe PICTURE.jpg WIDTH HEIGHT \"TARGET; TARGET\"".into());
    };
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    let api_key = ApiKey::new(&std::env::var("OPENAI_API_KEY")?);
    let model = std::env::var("OSD_LOCATOR_MODEL").unwrap_or_else(|_| "gpt-6-luna".to_owned());
    let runs: usize = std::env::var("OSD_PROBE_RUNS").ok().and_then(|runs| runs.parse().ok()).unwrap_or(3);
    let jpeg = std::fs::read(path)?;
    let wanted = targets(wanted);
    let client = LocateClient::new();
    for run in 1..=runs {
        let started = Instant::now();
        let result = client.locate(&api_key, &model, &jpeg, width, height, &wanted, &|_| {});
        eprintln!("run {run}: {:.2} s  {result:?}", started.elapsed().as_secs_f64());
    }
    Ok(())
}
