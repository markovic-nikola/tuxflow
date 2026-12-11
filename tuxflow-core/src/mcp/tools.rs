use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    handler::server::wrapper::{Json, Parameters},
    model::{
        ListResourceTemplatesResult, ListResourcesResult, PaginatedRequestParams, RawResource,
        RawResourceTemplate, ReadResourceRequestParams, ReadResourceResult, Resource,
        ResourceContents, ResourceTemplate, ResourcesCapability, ServerInfo, ToolsCapability,
    },
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};

use crate::mcp::bridge::{CommandResult, McpBridge, McpCommand, ProcessSnapshot};
use crate::mcp::tasks::TaskList;

// --- Output types ---

#[derive(Serialize, schemars::JsonSchema)]
pub struct ProcessInfo {
    pub name: String,
    /// Running, Stopped, Crashed, Restarting or Reconnecting.
    pub status: String,
    pub command: String,
    /// Command, Agent, Terminal or SSH.
    pub category: String,
    /// The URL this process serves, once its output announced one. If a
    /// dev server is Running with a url, use that url instead of starting
    /// another server.
    pub url: Option<String>,
    pub working_dir: Option<String>,
}

impl From<&ProcessSnapshot> for ProcessInfo {
    fn from(p: &ProcessSnapshot) -> Self {
        ProcessInfo {
            name: p.name.clone(),
            status: p.status.clone(),
            command: p.command.clone(),
            category: p.category.clone(),
            url: p.url.clone(),
            working_dir: p.working_dir.clone(),
        }
    }
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ProcessListOutput {
    pub processes: Vec<ProcessInfo>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ProjectInfoOutput {
    pub total: usize,
    pub running: usize,
    pub processes: Vec<ProcessInfo>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ProcessStatusOutput {
    pub name: String,
    pub status: String,
    pub command: String,
    pub category: String,
    pub url: Option<String>,
    pub working_dir: Option<String>,
    pub pid: Option<i32>,
    pub restart_count: u32,
    pub uptime_secs: Option<u64>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct LogsOutput {
    pub process_name: String,
    pub lines: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct ActionResult {
    pub success: bool,
    pub message: String,
}

// --- Input types ---

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ProcessNameParam {
    /// Name of the process
    pub process_name: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct GetLogsParams {
    /// Name of the process
    pub process_name: String,
    /// Number of recent lines to return (default: 100)
    pub lines: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct CopyTextParams {
    /// The exact text to put on the clipboard
    pub text: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct SendFileParams {
    /// Path of the file on the machine you run on: absolute, ~/…, or
    /// relative to the project directory
    pub path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct ListTasksParams {
    /// Also return tasks already ticked off (default: false)
    pub include_done: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct AddTaskParams {
    /// What needs doing, in a few words
    pub title: String,
    /// The day it is due: YYYY-MM-DD, or today, tomorrow, a weekday (fri),
    /// +3d, +2w — read in the user's time zone
    pub date: String,
    /// Optional time of day, HH:MM (24-hour). With a time the user gets a
    /// desktop reminder when it comes; leave it out for "some time that day"
    pub time: Option<String>,
    /// Optional short notes the user reads under the title: a sentence or
    /// two on what it involves (a link, a step not to forget)
    pub notes: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct TaskIdParam {
    /// The task's id, from list_tasks
    pub id: String,
}

// --- Server ---

// `#[tool_router]` generates the `Self::tool_router()` constructor and
// `#[tool_handler]` routes through it directly, so the server holds no
// router of its own.
#[derive(Clone)]
pub struct TuxFlowMcpServer {
    bridge: McpBridge,
}

#[tool_router]
impl TuxFlowMcpServer {
    pub fn new(bridge: McpBridge) -> Self {
        Self { bridge }
    }

    /// Send the UI a command and wait for its answer.
    async fn ask_ui(
        &self,
        command: impl FnOnce(tokio::sync::oneshot::Sender<CommandResult>) -> McpCommand,
    ) -> Result<Json<ActionResult>, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.bridge
            .command_tx
            .send(command(tx))
            .map_err(|_| "TuxFlow is not running".to_string())?;
        match rx.await {
            Ok(CommandResult::Ok(message)) => Ok(Json(ActionResult {
                success: true,
                message,
            })),
            Ok(CommandResult::Error(message)) => Ok(Json(ActionResult {
                success: false,
                message,
            })),
            Err(_) => Err("Command channel closed".to_string()),
        }
    }

    #[tool(
        description = "List every process TuxFlow manages for this project, with status, command \
                       and the URL it serves. Call this BEFORE starting any dev server, watcher, \
                       test runner or other long-running command: if the user already runs it \
                       here, use that one (its url and get_process_logs) instead of starting \
                       your own, and do not stop or restart it unless asked to."
    )]
    fn list_processes(&self) -> Json<ProcessListOutput> {
        let state = self.bridge.process_state.lock().unwrap();
        let processes = state.values().map(ProcessInfo::from).collect();
        Json(ProcessListOutput { processes })
    }

    #[tool(description = "Get project information including all configured processes")]
    fn get_project_info(&self) -> Json<ProjectInfoOutput> {
        let state = self.bridge.process_state.lock().unwrap();
        let total = state.len();
        let running = state.values().filter(|p| p.status == "Running").count();
        let processes = state.values().map(ProcessInfo::from).collect();
        Json(ProjectInfoOutput {
            total,
            running,
            processes,
        })
    }

    #[tool(
        description = "Get detailed status of a specific process including PID, uptime, and restart count"
    )]
    fn get_process_status(
        &self,
        Parameters(params): Parameters<ProcessNameParam>,
    ) -> Result<Json<ProcessStatusOutput>, String> {
        let state = self.bridge.process_state.lock().unwrap();
        state
            .get(&params.process_name)
            .map(|s| {
                Json(ProcessStatusOutput {
                    name: s.name.clone(),
                    status: s.status.clone(),
                    command: s.command.clone(),
                    category: s.category.clone(),
                    url: s.url.clone(),
                    working_dir: s.working_dir.clone(),
                    pid: s.pid,
                    restart_count: s.restart_count,
                    uptime_secs: s.uptime_secs(),
                })
            })
            .ok_or_else(|| format!("Process '{}' not found", params.process_name))
    }

    #[tool(description = "Get recent terminal output from a process")]
    async fn get_process_logs(
        &self,
        Parameters(params): Parameters<GetLogsParams>,
    ) -> Result<Json<LogsOutput>, String> {
        let n = params.lines.unwrap_or(100);

        // Try the ring buffer first
        {
            let buffers = self.bridge.log_buffers.lock().unwrap();
            let log_lines = buffers
                .get(&params.process_name)
                .map(|b| b.recent(n))
                .unwrap_or_default();

            if !log_lines.is_empty() {
                return Ok(Json(LogsOutput {
                    process_name: params.process_name,
                    lines: log_lines,
                }));
            }
        }

        // Fallback: read directly from VTE terminal on the GTK thread
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.bridge
            .command_tx
            .send(McpCommand::ReadLogs {
                name: params.process_name.clone(),
                lines: n,
                reply: tx,
            })
            .map_err(|_| "TuxFlow is not running".to_string())?;

        match rx.await {
            Ok(CommandResult::Ok(text)) => Ok(Json(LogsOutput {
                process_name: params.process_name,
                lines: text.lines().map(String::from).collect(),
            })),
            Ok(CommandResult::Error(e)) => Err(e),
            Err(_) => Err("Command channel closed".to_string()),
        }
    }

    #[tool(
        description = "Restart a managed process (e.g. after changing its config). Only for a \
                       process the user asked you to restart, or that you started yourself."
    )]
    async fn restart_process(
        &self,
        Parameters(params): Parameters<ProcessNameParam>,
    ) -> Result<Json<ActionResult>, String> {
        self.ask_ui(|reply| McpCommand::RestartProcess {
            name: params.process_name,
            reply,
        })
        .await
    }

    #[tool(
        description = "Stop a running process. Do not stop a process the user is running \
                       unless they asked you to."
    )]
    async fn stop_process(
        &self,
        Parameters(params): Parameters<ProcessNameParam>,
    ) -> Result<Json<ActionResult>, String> {
        self.ask_ui(|reply| McpCommand::StopProcess {
            name: params.process_name,
            reply,
        })
        .await
    }

    #[tool(
        description = "Start a stopped process by name — the way to bring up a dev server this \
                       project already defines, rather than running your own copy."
    )]
    async fn start_process(
        &self,
        Parameters(params): Parameters<ProcessNameParam>,
    ) -> Result<Json<ActionResult>, String> {
        self.ask_ui(|reply| McpCommand::StartProcess {
            name: params.process_name,
            reply,
        })
        .await
    }

    #[tool(
        description = "Put text on the user's clipboard, on the machine they sit at (which is \
                       not the machine you run on when the project is remote). Use it whenever \
                       the user asks you to copy something, or asks for text they will paste \
                       elsewhere — a prompt for another agent, a command, a message, a snippet. \
                       Pass the text exactly as it should be pasted. The user sees a short note \
                       that their clipboard was replaced."
    )]
    async fn copy_to_clipboard(
        &self,
        Parameters(params): Parameters<CopyTextParams>,
    ) -> Result<Json<ActionResult>, String> {
        if params.text.is_empty() {
            return Err("Nothing to copy: text is empty".to_string());
        }
        self.ask_ui(|reply| McpCommand::CopyText {
            text: params.text,
            reply,
        })
        .await
    }

    #[tool(
        description = "Give the user a file you produced or they asked for — a PDF, document, \
                       image, archive, export. On a remote project the file is downloaded to \
                       the Downloads folder of the machine the user sits at; they get a note \
                       with buttons to open it. Use it instead of telling the user where a file \
                       lies on a server they would have to copy it from. A file you make only \
                       to hand over (not something the project should contain) belongs under \
                       /tmp, not in the project tree, where it would show up in git. One \
                       regular file per call, up to 100 MB; an existing download is never overwritten."
    )]
    async fn send_file(
        &self,
        Parameters(params): Parameters<SendFileParams>,
    ) -> Result<Json<ActionResult>, String> {
        self.ask_ui(|reply| McpCommand::SendFile {
            path: params.path,
            reply,
        })
        .await
    }

    #[tool(
        description = "List this project's scheduled tasks from the user's TuxFlow schedule \
                       (things to do on a date: a release, a renewal, a follow-up), earliest \
                       first, with today's date as the user's clock has it. Call it when the \
                       user asks what is planned, due or overdue for this project."
    )]
    async fn list_tasks(
        &self,
        Parameters(params): Parameters<ListTasksParams>,
    ) -> Result<Json<TaskList>, String> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.bridge
            .command_tx
            .send(McpCommand::ListTasks {
                include_done: params.include_done.unwrap_or(false),
                reply,
            })
            .map_err(|_| "TuxFlow is not running".to_string())?;
        answer
            .await
            .map(Json)
            .map_err(|_| "Command channel closed".to_string())
    }

    #[tool(
        description = "Add a dated task for this project to the user's TuxFlow schedule. Use it \
                       when the user asks to be reminded of something, to schedule or plan it \
                       for a day, or names a date something must happen by. Do not add tasks on \
                       your own initiative. The reply says which day was understood; the user \
                       sees a short note that the task was added."
    )]
    async fn add_task(
        &self,
        Parameters(params): Parameters<AddTaskParams>,
    ) -> Result<Json<ActionResult>, String> {
        self.ask_ui(|reply| McpCommand::AddTask {
            title: params.title,
            date: params.date,
            time: params.time,
            notes: params.notes,
            reply,
        })
        .await
    }

    #[tool(
        description = "Tick off one of this project's scheduled tasks by id (from list_tasks). \
                       Only when the user says it is done, or asked you to do it and you have."
    )]
    async fn complete_task(
        &self,
        Parameters(params): Parameters<TaskIdParam>,
    ) -> Result<Json<ActionResult>, String> {
        self.ask_ui(|reply| McpCommand::CompleteTask {
            id: params.id,
            reply,
        })
        .await
    }
}

#[tool_handler]
impl ServerHandler for TuxFlowMcpServer {
    fn get_info(&self) -> ServerInfo {
        let mut info = ServerInfo::default();
        // Both must be ADVERTISED: `tools/list` answers either way, but a
        // client that reads no `tools` capability never asks (Claude Code
        // showed the instructions below and not one tool to follow them
        // with). `#[tool_handler]` only adds it to a `get_info` it writes
        // itself, and this one is ours.
        info.capabilities.tools = Some(ToolsCapability::default());
        info.capabilities.resources = Some(ResourcesCapability::default());
        info.server_info.name = "tuxflow".into();
        info.instructions = Some(
            "TuxFlow manages this project's long-running processes (dev servers, watchers, \
             test runners) in its own terminals, and the user is watching them. Before you \
             start a dev server or any other long-running command, call list_processes: if it \
             is already Running here, use it — its `url` is where it serves and \
             get_process_logs shows its output — and do not start a second copy, and do not \
             stop or restart it unless the user asked. If a defined process is Stopped and you \
             need it, start_process brings it up under the user's eyes rather than in your own \
             shell. Two tools reach the user's own machine, which is not yours when the \
             project is remote: copy_to_clipboard puts text on their clipboard (use it when \
             they ask you to copy something or to write text they will paste elsewhere), and \
             send_file delivers a file you produced to their Downloads folder (create such a \
             file under /tmp unless it belongs in the project). The user also keeps a \
             schedule of dated tasks per project: list_tasks reads this project's, add_task \
             adds one when they ask to be reminded or to plan something for a day, and \
             complete_task ticks one off. Resources: tuxflow://processes, tuxflow://logs/{name}, tuxflow://config."
                .into(),
        );
        info
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let mut resources = vec![
            Resource {
                raw: RawResource::new("tuxflow://processes", "processes")
                    .with_description("JSON list of all managed processes with status")
                    .with_mime_type("application/json"),
                annotations: None,
            },
            Resource {
                raw: RawResource::new("tuxflow://config", "config")
                    .with_description("Current project configuration")
                    .with_mime_type("application/json"),
                annotations: None,
            },
        ];

        // Add a resource for each known process's logs
        let state = self.bridge.process_state.lock().unwrap();
        for name in state.keys() {
            resources.push(Resource {
                raw: RawResource::new(format!("tuxflow://logs/{name}"), format!("logs/{name}"))
                    .with_description(format!("Recent terminal output from '{name}'"))
                    .with_mime_type("text/plain"),
                annotations: None,
            });
        }

        Ok(ListResourcesResult {
            resources,
            meta: None,
            next_cursor: None,
        })
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult {
            resource_templates: vec![ResourceTemplate {
                raw: RawResourceTemplate::new("tuxflow://logs/{name}", "process_logs")
                    .with_description("Recent terminal output from a named process")
                    .with_mime_type("text/plain"),
                annotations: None,
            }],
            meta: None,
            next_cursor: None,
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, McpError> {
        let uri = &request.uri;

        if uri == "tuxflow://processes" {
            let state = self.bridge.process_state.lock().unwrap();
            let processes: Vec<ProcessInfo> = state.values().map(ProcessInfo::from).collect();
            let json = serde_json::to_string_pretty(&processes).unwrap_or_default();
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(json, uri.clone()).with_mime_type("application/json"),
            ]));
        }

        if uri == "tuxflow://config" {
            let state = self.bridge.process_state.lock().unwrap();
            let config: Vec<serde_json::Value> = state
                .values()
                .map(|p| {
                    serde_json::json!({
                        "name": p.name,
                        "command": p.command,
                        "category": p.category,
                        "status": p.status,
                        "url": p.url,
                        "working_dir": p.working_dir,
                        "pid": p.pid,
                        "restart_count": p.restart_count,
                        "uptime_secs": p.uptime_secs(),
                    })
                })
                .collect();
            let json = serde_json::to_string_pretty(&config).unwrap_or_default();
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(json, uri.clone()).with_mime_type("application/json"),
            ]));
        }

        if let Some(name) = uri.strip_prefix("tuxflow://logs/") {
            // Try ring buffer first
            {
                let buffers = self.bridge.log_buffers.lock().unwrap();
                if let Some(buffer) = buffers.get(name) {
                    let lines = buffer.recent(200);
                    if !lines.is_empty() {
                        let text = lines.join("\n");
                        return Ok(ReadResourceResult::new(vec![
                            ResourceContents::text(text, uri.clone()).with_mime_type("text/plain"),
                        ]));
                    }
                }
            }

            // Fallback: read from VTE via bridge
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.bridge
                .command_tx
                .send(McpCommand::ReadLogs {
                    name: name.to_string(),
                    lines: 200,
                    reply: tx,
                })
                .map_err(|_| McpError::internal_error("TuxFlow is not running", None))?;

            match rx.await {
                Ok(CommandResult::Ok(text)) => {
                    return Ok(ReadResourceResult::new(vec![
                        ResourceContents::text(text, uri.clone()).with_mime_type("text/plain"),
                    ]));
                }
                Ok(CommandResult::Error(e)) => {
                    return Err(McpError::internal_error(e, None));
                }
                Err(_) => {
                    return Err(McpError::internal_error("Command channel closed", None));
                }
            }
        }

        Err(McpError::resource_not_found(
            format!("Unknown resource URI: {uri}"),
            None,
        ))
    }
}
