//! Starts the servers of an MCP configuration, lists the tools each offers and the ones the
//! file allows, and, given a URL, opens it with `browser_navigate` and prints the start of
//! the page as the model would get it.
//!
//! `cargo run -p osd-mcp --example mcp_probe -- examples/mcp-playwright.json https://example.com`

#![allow(clippy::print_stdout)]

use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("give the configuration's path")?;
    let url = args.next();
    let config = osd_mcp::config::parse(&std::fs::read_to_string(path)?)?;
    for server_config in &config.servers {
        let started = Instant::now();
        let (mut server, tools) = osd_mcp::McpServer::start(server_config, Duration::from_secs(120))?;
        println!(
            "{}: started in {:.1} s with {} tools",
            server.name(),
            started.elapsed().as_secs_f64(),
            tools.len()
        );
        for name in &server_config.tools {
            let has = tools.iter().any(|tool| &tool.name == name);
            println!("  {name}: {}", if has { "offered" } else { "MISSING" });
        }
        if let Some(url) = &url {
            let started = Instant::now();
            let output = server.call(
                "browser_navigate",
                &serde_json::json!({ "url": url }),
                Duration::from_secs(60),
            )?;
            let start: String = output.text.chars().take(600).collect();
            println!(
                "navigate: {:.1} s, error {}, {} characters\n{start}",
                started.elapsed().as_secs_f64(),
                output.is_error,
                output.text.chars().count()
            );
            let started = Instant::now();
            let output = server.call("browser_snapshot", &serde_json::json!({}), Duration::from_secs(60))?;
            let start: String = output.text.chars().take(900).collect();
            println!(
                "snapshot: {:.1} s, {} characters\n{start}",
                started.elapsed().as_secs_f64(),
                output.text.chars().count()
            );
        }
    }
    Ok(())
}
