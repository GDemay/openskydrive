//! A running MCP server: a child process spoken to over its standard input and output.

use crate::config::ServerConfig;
use crate::rpc::{self, CallOutput, Incoming, ToolInfo};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Longest line read from a server; longer ones are dropped.
const MAX_LINE: usize = 4 * 1024 * 1024;
/// How long a server may take to exit after its input closes, before it is killed.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How often a waiting call looks whether it was stopped.
const STOP_POLL: Duration = Duration::from_millis(100);
/// The environment a server gets: enough to find its programs, nothing else (no keys).
const PASSED_ENV: [&str; 5] = ["HOME", "TMPDIR", "LANG", "USER", "SHELL"];

/// Why talking to a server failed.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// The program could not be started.
    #[error("the MCP server \"{server}\" could not be started: {reason}")]
    Start {
        /// The server's name.
        server: String,
        /// Why.
        reason: String,
    },
    /// No answer in time.
    #[error("the MCP server \"{0}\" did not answer in time")]
    Timeout(String),
    /// The server ended.
    #[error("the MCP server \"{0}\" stopped")]
    Gone(String),
    /// The person stopped the call; the server was told to drop it.
    #[error("the call to the MCP server \"{0}\" was stopped")]
    Stopped(String),
    /// The server answered with an error.
    #[error("the MCP server \"{server}\" refused: {reason}")]
    Refused {
        /// The server's name.
        server: String,
        /// Its message.
        reason: String,
    },
}

/// A started server.
#[derive(Debug)]
pub struct McpServer {
    name: String,
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
}

impl McpServer {
    /// Starts the server, introduces this client and lists its tools.
    ///
    /// The program runs without a shell, with its own directory added to a `PATH` taken
    /// from this process (so `npx` finds `node`), and with only a few other variables:
    /// never the OpenAI key or anything else of this process's environment.
    ///
    /// # Errors
    /// Returns an error when the program cannot start or does not answer within `timeout`.
    pub fn start(config: &ServerConfig, timeout: Duration) -> Result<(Self, Vec<ToolInfo>), McpError> {
        let start_error = |reason: String| McpError::Start { server: config.name.clone(), reason };
        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for name in PASSED_ENV {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command.env("PATH", search_path(&config.command, std::env::var_os("PATH")));
        // Files a server writes by a relative name (Playwright's page snapshots) go to a
        // folder of its own, never into wherever the app was started.
        let folder = work_folder(&std::env::temp_dir(), &config.name);
        std::fs::create_dir_all(&folder).map_err(|error| start_error(format!("its folder: {error}")))?;
        command.current_dir(&folder);
        // Its own process group, so the programs it starts (`npx` starts node, which starts
        // a browser) end with it.
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().map_err(|error| start_error(error.to_string()))?;
        remember_group(child.id());
        let input = child.stdin.take();
        let Some(output) = child.stdout.take() else {
            let _ = child.kill();
            return Err(start_error("no output stream".to_owned()));
        };
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || read_lines(output, &sender));
        let mut server = Self { name: config.name.clone(), child, input, lines, next_id: 1 };
        server.request(rpc::initialize, timeout, &|| false)?;
        server.send(&rpc::initialized())?;
        let tools = rpc::tools_from(&server.request(rpc::list_tools, timeout, &|| false)?);
        Ok((server, tools))
    }

    /// The server's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Calls one of the server's tools.
    ///
    /// # Errors
    /// Returns an error when the server does not answer within `timeout`, stopped, or
    /// refused the request itself (a tool that fails answers normally, with `is_error`).
    pub fn call(&mut self, tool: &str, arguments: &Value, timeout: Duration) -> Result<CallOutput, McpError> {
        self.call_until(tool, arguments, timeout, &|| false)
    }

    /// Calls one of the server's tools, giving up as soon as `should_stop` holds: the
    /// server is then told to cancel the request.
    ///
    /// # Errors
    /// As [`McpServer::call`], and [`McpError::Stopped`] when it was stopped.
    pub fn call_until(
        &mut self,
        tool: &str,
        arguments: &Value,
        timeout: Duration,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<CallOutput, McpError> {
        let result = self.request(|id| rpc::call_tool(id, tool, arguments), timeout, should_stop)?;
        Ok(rpc::call_output(&result))
    }

    fn send(&mut self, line: &str) -> Result<(), McpError> {
        let gone = || McpError::Gone(self.name.clone());
        let input = self.input.as_mut().ok_or_else(gone)?;
        writeln!(input, "{line}").and_then(|()| input.flush()).map_err(|_| McpError::Gone(self.name.clone()))
    }

    /// Sends a request and waits for its answer, refusing what the server asks meanwhile.
    fn request(
        &mut self,
        message: impl Fn(u64) -> String,
        timeout: Duration,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&message(id))?;
        let deadline = Instant::now() + timeout;
        loop {
            if should_stop() {
                // Best effort: a server that ignores it finishes on its own, unanswered.
                let _ = self.send(&rpc::cancelled(id));
                return Err(McpError::Stopped(self.name.clone()));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // It may still be working on it; it is asked to stop, so it does not finish
                // after the caller was told it failed.
                let _ = self.send(&rpc::cancelled(id));
                return Err(McpError::Timeout(self.name.clone()));
            }
            let line = match self.lines.recv_timeout(left.min(STOP_POLL)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(McpError::Gone(self.name.clone())),
            };
            match rpc::parse_line(&line) {
                Incoming::Response { id: answered, outcome } if answered == id => {
                    return outcome.map_err(|reason| McpError::Refused { server: self.name.clone(), reason });
                }
                Incoming::Request { id, method } if method == "ping" => self.send(&rpc::pong(&id))?,
                Incoming::Request { id, .. } => self.send(&rpc::method_not_found(&id))?,
                // An answer to an earlier request that timed out, or a notification.
                Incoming::Response { .. } | Incoming::Other => {}
            }
        }
    }
}

impl Drop for McpServer {
    /// Closes the server's input, which tells it to exit, gives it a moment, then ends its
    /// whole process group: a browser it started must not outlive it.
    fn drop(&mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + EXIT_GRACE;
        // Polled without reaping, so the group id cannot be taken by another group meanwhile.
        while Instant::now() < deadline && !has_exited(self.child.id()) {
            std::thread::sleep(Duration::from_millis(50));
        }
        // Under the registry's lock, so `kill_all` never signals a group id freed meanwhile.
        let mut groups = GROUPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        kill_group(self.child.id());
        groups.retain(|group| *group != self.child.id());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The process groups of the servers still running, for [`kill_all`].
static GROUPS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

fn remember_group(id: u32) {
    GROUPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(id);
}

/// Ends every started server and what it started. For an app about to exit without
/// dropping its servers: they run in their own process groups, so they would live on.
pub fn kill_all() {
    // Held while killing: a server being dropped meanwhile waits, its group still reserved.
    let mut groups = GROUPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for group in groups.drain(..) {
        kill_group(group);
    }
}

/// Sends KILL to a process group. The id is a number, passed as one argument, no shell.
fn kill_group(id: u32) {
    let _ = Command::new("/bin/kill")
        .arg("-KILL")
        .arg(format!("-{id}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// True when the process has ended (a zombie counts), without reaping it.
fn has_exited(id: u32) -> bool {
    // `ps` prints the state of the process, or nothing once it is gone.
    Command::new("/bin/ps")
        .args(["-o", "stat=", "-p", &id.to_string()])
        .stderr(Stdio::null())
        .output()
        .map(|output| {
            let state = String::from_utf8_lossy(&output.stdout);
            state.trim().is_empty() || state.trim_start().starts_with('Z')
        })
        .unwrap_or(true)
}

/// The folder a server runs in: one per server name, under the temporary folder.
fn work_folder(temporary: &Path, server: &str) -> std::path::PathBuf {
    temporary.join("openskydrive-mcp").join(server)
}

/// The `PATH` a server gets: the directory of its program first, then this process's.
fn search_path(command: &str, inherited: Option<std::ffi::OsString>) -> std::ffi::OsString {
    let mut path = std::ffi::OsString::new();
    if let Some(directory) = Path::new(command).parent().filter(|directory| !directory.as_os_str().is_empty())
    {
        path.push(directory);
        path.push(":");
    }
    path.push(inherited.unwrap_or_else(|| "/usr/bin:/bin".into()));
    path
}

/// Hands each line of `output` to `sender` until the stream ends or nobody listens.
fn read_lines(output: impl std::io::Read, sender: &mpsc::Sender<String>) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        match std::io::Read::take(&mut reader, MAX_LINE as u64 + 1).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            // Too long to be a message, newline included: dropped. When it was cut off before
            // its newline, the rest of it is skipped too, and nothing after it.
            Ok(_) if line.len() > MAX_LINE => {
                if line.last() != Some(&b'\n') && !skip_line(&mut reader) {
                    return;
                }
            }
            Ok(_) => {
                if sender.send(String::from_utf8_lossy(&line).trim_end().to_owned()).is_err() {
                    return;
                }
            }
        }
    }
}

/// Reads up to the end of the current line without keeping it. False when the stream ended.
fn skip_line(reader: &mut impl BufRead) -> bool {
    loop {
        let (is_end, used) = match reader.fill_buf() {
            Ok([]) | Err(_) => return false,
            Ok(buffer) => match buffer.iter().position(|byte| *byte == b'\n') {
                Some(at) => (true, at + 1),
                None => (false, buffer.len()),
            },
        };
        reader.consume(used);
        if is_end {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_server_works_in_its_own_folder() {
        assert_eq!(
            work_folder(Path::new("/tmp"), "playwright"),
            Path::new("/tmp/openskydrive-mcp/playwright")
        );
    }

    #[test]
    fn the_programs_own_folder_comes_first_on_its_path() {
        assert_eq!(
            search_path("/opt/homebrew/bin/npx", Some("/usr/bin".into())),
            "/opt/homebrew/bin:/usr/bin"
        );
        assert_eq!(search_path("npx", Some("/usr/bin".into())), "/usr/bin");
        assert_eq!(search_path("npx", None), "/usr/bin:/bin");
    }

    #[test]
    fn lines_are_read_one_by_one_and_overlong_ones_dropped() {
        let (sender, lines) = mpsc::channel();
        let long = "x".repeat(MAX_LINE + 10);
        let text = format!("one\n{long}\ntwo\n");
        read_lines(text.as_bytes(), &sender);
        drop(sender);
        let read: Vec<String> = lines.iter().collect();
        assert_eq!(read, ["one", "two"]);
    }

    /// A tiny MCP server written in shell, for the round trip: it answers initialize, the
    /// tool list and one call, then waits for its input to close.
    const FAKE_SERVER: &str = r#"
read -r line; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{}}}'
read -r line
read -r line; echo '{"jsonrpc":"2.0","method":"notifications/message"}'; echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"Echoes","inputSchema":{"type":"object"}}]}}'
read -r line; echo '{"jsonrpc":"2.0","id":"q","method":"roots/list"}'; read -r answer; echo '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"hello"}]}}'
read -r line
"#;

    #[test]
    fn a_server_is_started_listed_called_and_stopped() {
        let config = ServerConfig {
            name: "fake".to_owned(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), FAKE_SERVER.to_owned()],
            tools: vec!["echo".to_owned()],
            ask_first: Vec::new(),
        };
        let (mut server, tools) =
            McpServer::start(&config, Duration::from_secs(5)).expect("the fake server starts");
        assert_eq!(tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["echo"]);
        let output = server.call("echo", &serde_json::json!({}), Duration::from_secs(5)).expect("a call");
        assert_eq!(output.text, "hello");
        drop(server);
    }

    #[test]
    fn a_silent_server_times_out_and_a_missing_one_does_not_start() {
        let silent = ServerConfig {
            name: "silent".to_owned(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "sleep 5".to_owned()],
            tools: vec!["t".to_owned()],
            ask_first: Vec::new(),
        };
        assert!(matches!(McpServer::start(&silent, Duration::from_millis(200)), Err(McpError::Timeout(_))));
        let missing = ServerConfig { command: "/no/such/program".to_owned(), ..silent };
        assert!(matches!(McpServer::start(&missing, Duration::from_secs(1)), Err(McpError::Start { .. })));
    }

    /// A configuration that runs `script` with `/bin/sh -c`.
    fn shell_server(name: &str, script: &str) -> ServerConfig {
        ServerConfig {
            name: name.to_owned(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            tools: vec!["echo".to_owned()],
            ask_first: Vec::new(),
        }
    }

    const INITIALIZED: &str = r#"read -r line; echo '{"jsonrpc":"2.0","id":1,"result":{}}'; read -r line; "#;
    const LISTED: &str =
        r#"read -r line; echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo"}]}}'; "#;

    #[test]
    fn a_server_that_exits_at_once_is_gone() {
        let result = McpServer::start(&shell_server("gone", "exit 0"), Duration::from_secs(5));
        assert!(matches!(result, Err(McpError::Gone(name)) if name == "gone"));
    }

    #[test]
    fn a_server_that_exits_after_initialize_is_gone_when_its_tools_are_listed() {
        let script = format!("{INITIALIZED}exit 0");
        let result = McpServer::start(&shell_server("short", &script), Duration::from_secs(5));
        assert!(matches!(result, Err(McpError::Gone(_))), "{result:?}");
    }

    #[test]
    fn a_server_that_answers_initialize_with_an_error_is_refused_with_its_message() {
        let script = r#"read -r line; echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"bad version"}}'; read -r line"#;
        let result = McpServer::start(&shell_server("picky", script), Duration::from_secs(5));
        match result {
            Err(McpError::Refused { server, reason }) => {
                assert_eq!(server, "picky");
                assert_eq!(reason, "bad version");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn an_answer_to_a_stale_id_is_skipped_until_the_right_one_comes() {
        let script = format!(
            "{INITIALIZED}read -r line; echo '{{\"id\":99,\"result\":{{\"tools\":[{{\"name\":\"stale\"}}]}}}}'; \
             echo 'not json'; echo '{{\"id\":2,\"result\":{{\"tools\":[{{\"name\":\"echo\"}}]}}}}'; read -r line"
        );
        let (server, tools) =
            McpServer::start(&shell_server("stale", &script), Duration::from_secs(5)).expect("starts");
        assert_eq!(tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["echo"]);
        drop(server);
    }

    #[test]
    fn a_tool_call_the_server_refuses_is_an_error_and_a_failing_tool_is_not() {
        let script = format!(
            "{INITIALIZED}{LISTED}read -r line; echo '{{\"id\":3,\"error\":{{\"message\":\"unknown tool\"}}}}'; \
             read -r line; echo '{{\"id\":4,\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"boom\"}}],\"isError\":true}}}}'; read -r line"
        );
        let (mut server, _) =
            McpServer::start(&shell_server("calls", &script), Duration::from_secs(5)).expect("starts");
        let arguments = serde_json::json!({});
        let refused = server.call("echo", &arguments, Duration::from_secs(5));
        assert!(matches!(refused, Err(McpError::Refused { ref reason, .. }) if reason == "unknown tool"));
        let failed = server.call("echo", &arguments, Duration::from_secs(5)).expect("a normal answer");
        assert!(failed.is_error);
        assert_eq!(failed.text, "boom");
    }

    #[test]
    fn a_call_times_out_when_the_server_goes_quiet_and_a_late_answer_is_skipped_next_time() {
        let script = format!(
            "{INITIALIZED}{LISTED}read -r line; sleep 1; echo '{{\"id\":3,\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"late\"}}]}}}}'; \
             read -r line; echo '{{\"id\":4,\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"fresh\"}}]}}}}'; read -r line"
        );
        let (mut server, _) =
            McpServer::start(&shell_server("slow", &script), Duration::from_secs(5)).expect("starts");
        let arguments = serde_json::json!({});
        let first = server.call("echo", &arguments, Duration::from_millis(200));
        assert!(matches!(first, Err(McpError::Timeout(_))), "{first:?}");
        let second = server.call("echo", &arguments, Duration::from_secs(5)).expect("the next call");
        assert_eq!(second.text, "fresh");
    }

    #[test]
    fn a_server_that_dies_during_a_call_is_gone_and_stays_gone() {
        let script = format!("{INITIALIZED}{LISTED}read -r line; exit 0");
        let (mut server, _) =
            McpServer::start(&shell_server("dies", &script), Duration::from_secs(5)).expect("starts");
        let arguments = serde_json::json!({});
        assert!(matches!(server.call("echo", &arguments, Duration::from_secs(5)), Err(McpError::Gone(_))));
        assert!(matches!(server.call("echo", &arguments, Duration::from_secs(5)), Err(McpError::Gone(_))));
    }

    #[test]
    fn a_server_that_asks_for_something_gets_a_refusal_with_its_own_id() {
        let script = format!(
            "{INITIALIZED}{LISTED}read -r line; echo '{{\"id\":\"s-1\",\"method\":\"sampling/createMessage\"}}'; \
             read -r answer; case \"$answer\" in *-32601*) case \"$answer\" in *'\"id\":\"s-1\"'*) text=refused;; *) text=\"wrong:$answer\";; esac;; *) text=\"wrong:$answer\";; esac; \
             echo \"{{\\\"id\\\":3,\\\"result\\\":{{\\\"content\\\":[{{\\\"type\\\":\\\"text\\\",\\\"text\\\":\\\"$text\\\"}}]}}}}\"; read -r line"
        );
        let (mut server, _) =
            McpServer::start(&shell_server("asker", &script), Duration::from_secs(5)).expect("starts");
        let output = server.call("echo", &serde_json::json!({}), Duration::from_secs(5)).expect("a call");
        assert_eq!(output.text, "refused");
    }

    #[test]
    fn a_server_that_never_exits_is_killed_when_dropped() {
        let script = format!("{INITIALIZED}{LISTED}trap '' HUP; while true; do sleep 1; done");
        let (server, _) =
            McpServer::start(&shell_server("stubborn", &script), Duration::from_secs(5)).expect("starts");
        assert_eq!(server.name(), "stubborn");
        let started = Instant::now();
        drop(server);
        assert!(started.elapsed() < EXIT_GRACE + Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[test]
    fn the_server_does_not_inherit_the_environment_of_this_process() {
        // Cargo sets CARGO_MANIFEST_DIR for the test process; the server must not see it.
        let script = format!(
            "{INITIALIZED}{LISTED}read -r line; echo \"{{\\\"id\\\":3,\\\"result\\\":{{\\\"content\\\":[{{\\\"type\\\":\\\"text\\\",\\\"text\\\":\\\"[$CARGO_MANIFEST_DIR][x]\\\"}}]}}}}\"; read -r line"
        );
        let (mut server, _) =
            McpServer::start(&shell_server("envcheck", &script), Duration::from_secs(5)).expect("starts");
        let output = server.call("echo", &serde_json::json!({}), Duration::from_secs(5)).expect("a call");
        assert_eq!(output.text, "[][x]");
    }

    #[test]
    fn a_working_folder_is_made_for_the_server_and_it_runs_in_it() {
        let script = format!(
            "{INITIALIZED}{LISTED}read -r line; echo \"{{\\\"id\\\":3,\\\"result\\\":{{\\\"content\\\":[{{\\\"type\\\":\\\"text\\\",\\\"text\\\":\\\"$(pwd -P)\\\"}}]}}}}\"; read -r line"
        );
        let (mut server, _) =
            McpServer::start(&shell_server("cwdcheck", &script), Duration::from_secs(5)).expect("starts");
        let output = server.call("echo", &serde_json::json!({}), Duration::from_secs(5)).expect("a call");
        assert!(output.text.ends_with("openskydrive-mcp/cwdcheck"), "{}", output.text);
    }

    #[test]
    fn a_program_that_is_a_directory_or_not_executable_does_not_start() {
        let directory = ServerConfig { command: "/tmp".to_owned(), ..shell_server("dir", "") };
        assert!(matches!(McpServer::start(&directory, Duration::from_secs(1)), Err(McpError::Start { .. })));
    }

    #[test]
    fn a_line_one_byte_over_the_cap_is_dropped_without_losing_the_next_line() {
        let (sender, lines) = mpsc::channel();
        // Exactly at the cap is kept; one over is dropped; the reader must stay in step.
        let at_cap = "a".repeat(MAX_LINE - 1);
        let over = "b".repeat(MAX_LINE);
        let text = format!("{at_cap}\n{over}\nafter\n");
        read_lines(text.as_bytes(), &sender);
        drop(sender);
        let read: Vec<String> = lines.iter().collect();
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].len(), MAX_LINE - 1);
        assert_eq!(read[1], "after");
    }

    #[test]
    fn a_last_line_without_a_newline_and_invalid_utf8_are_still_delivered() {
        let (sender, lines) = mpsc::channel();
        read_lines(&b"one\r\n\xff\xfebad\nlast"[..], &sender);
        drop(sender);
        let read: Vec<String> = lines.iter().collect();
        assert_eq!(read[0], "one");
        assert!(read[1].contains('\u{fffd}') && read[1].ends_with("bad"));
        assert_eq!(read[2], "last");
    }

    #[test]
    fn the_reader_stops_when_nobody_listens() {
        let (sender, lines) = mpsc::channel();
        drop(lines);
        read_lines(&b"one\ntwo\n"[..], &sender);
    }

    #[test]
    fn the_search_path_ignores_a_bare_program_name_and_a_root_level_program() {
        assert_eq!(search_path("./npx", Some("/bin".into())), ".:/bin");
        assert_eq!(search_path("/npx", Some("/bin".into())), "/:/bin");
    }
}
