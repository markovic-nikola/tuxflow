//! The app's own MCP socket as the test's eyes: process status, pid,
//! restart count and terminal text, straight from the state the sidebar
//! draws. Speaks newline-delimited JSON-RPC to
//! `$XDG_RUNTIME_DIR/tuxflow-<project>.sock` — what `tuxflow-mcp` relays.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

pub struct Mcp {
    r: BufReader<UnixStream>,
    w: UnixStream,
    next_id: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub status: String,
    pub pid: Option<i64>,
    pub restart_count: u64,
}

impl Mcp {
    /// Connects and does the handshake; `None` while the socket is not up.
    pub fn connect(socket: &Path) -> Option<Mcp> {
        let w = UnixStream::connect(socket).ok()?;
        w.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
        let r = BufReader::new(w.try_clone().ok()?);
        let mut m = Mcp { r, w, next_id: 1 };
        let init = m.call(
            "initialize",
            json!({"protocolVersion": "2025-03-26", "capabilities": {},
                   "clientInfo": {"name": "tuxflow-e2e", "version": "0"}}),
        )?;
        init.get("result")?;
        writeln!(
            m.w,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .ok()?;
        Some(m)
    }

    fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.w, "{req}").ok()?;
        self.w.flush().ok()?;
        let mut line = String::new();
        loop {
            line.clear();
            if self.r.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let v: Value = serde_json::from_str(&line).ok()?;
            if v.get("id") == Some(&json!(id)) {
                return Some(v);
            }
        }
    }

    /// A tool's structured result, or its error text as `Err`.
    pub fn tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let v = self
            .call("tools/call", json!({"name": name, "arguments": args}))
            .ok_or("socket closed")?;
        let result = v.get("result").ok_or_else(|| v.to_string())?;
        if result.get("isError") == Some(&json!(true)) {
            return Err(result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_string());
        }
        Ok(result
            .get("structuredContent")
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn status(&mut self, process: &str) -> Option<Status> {
        let v = self
            .tool("get_process_status", json!({"process_name": process}))
            .ok()?;
        Some(Status {
            status: v["status"].as_str()?.to_string(),
            pid: v["pid"].as_i64(),
            restart_count: v["restart_count"].as_u64().unwrap_or(0),
        })
    }

    /// The process's terminal text, scrollback included, oldest first.
    pub fn logs(&mut self, process: &str) -> String {
        self.tool(
            "get_process_logs",
            json!({"process_name": process, "lines": 2000}),
        )
        .ok()
        .and_then(|v| {
            v["lines"].as_array().map(|ls| {
                ls.iter()
                    .filter_map(|l| l.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        })
        .unwrap_or_default()
    }

    /// A process's sidebar section: "command", "agent", "terminal", "ssh".
    pub fn category(&mut self, process: &str) -> Option<String> {
        let v = self.tool("list_processes", json!({})).ok()?;
        v["processes"]
            .as_array()?
            .iter()
            .find(|p| p["name"] == process)?["category"]
            .as_str()
            .map(|c| c.to_lowercase())
    }

    pub fn names(&mut self) -> Vec<String> {
        self.tool("list_processes", json!({}))
            .ok()
            .and_then(|v| {
                v["processes"].as_array().map(|ps| {
                    ps.iter()
                        .filter_map(|p| p["name"].as_str().map(String::from))
                        .collect()
                })
            })
            .unwrap_or_default()
    }
}
