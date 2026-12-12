//! Standalone fake Claude Code CLI used by the driver tests.

use std::env;
use std::ffi::OsString;
use std::fmt::{self, Display, Formatter, Write as _};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

const TICK: Duration = Duration::from_millis(20);
const CC_SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"session_id":"cc-fake"}"#;
const CC_INIT: &str = r#"{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model"}"#;
const EMPTY_TOOLS_INIT: &str = r#"{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":[]}"#;
const NESTED_INIT: &str = r#"{"type":"system","subtype":"init","session_id":"child-session","parent_tool_use_id":"task"}"#;
const NEWER_TITLE: &str = r#"{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Newer native title"}"#;

fn setting(name: &str) -> String {
    env::var(name).unwrap_or_default()
}

fn enabled(name: &str) -> bool {
    setting(name) == "yes"
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|path| !path.is_empty()).map(PathBuf::from)
}

fn required_path(name: &str) -> PathBuf {
    env_path(name).unwrap_or_else(|| panic!("{name} must name a fixture file"))
}

fn append(path: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

fn write_args(file: File, args: &[OsString], separator: &[u8]) -> io::Result<()> {
    let mut file = BufWriter::new(file);
    for (i, arg) in args.iter().enumerate() {
        if i != 0 {
            file.write_all(separator)?;
        }
        file.write_all(arg.as_encoded_bytes())?;
    }
    file.write_all(b"\n")?;
    file.flush()
}

#[cfg(unix)]
fn terminate_by_signal() {
    unsafe extern "C" {
        fn raise(signal: std::ffi::c_int) -> std::ffi::c_int;
    }
    const SIGTERM: std::ffi::c_int = 15;
    // The startup test needs a real signal exit status, not a numeric exit code.
    unsafe { raise(SIGTERM) };
}

// The driver writes compact JSON. Keep extracted strings in their wire form so
// they can be echoed without unescaping and then re-escaping them.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.rmatch_indices(key).find_map(|(i, _)| {
        let before = line[..i].strip_suffix('"')?;
        if before.ends_with('\\') {
            return None;
        }
        let value = line[i + key.len()..].strip_prefix("\":\"")?;
        let mut escaped = false;
        let end = value.bytes().position(|byte| {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return true;
            }
            false
        })?;
        Some(&value[..end])
    })
}

struct Quoted<'a>(&'a str);

impl Display for Quoted<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        let mut start = 0;
        for (index, ch) in self.0.char_indices() {
            match ch {
                '"' | '\\' => write!(f, "{}\\{ch}", &self.0[start..index])?,
                '\0'..='\x1f' => write!(f, "{}\\u{:04x}", &self.0[start..index], ch as u32)?,
                _ => continue,
            }
            start = index + 1;
        }
        f.write_str(&self.0[start..])?;
        f.write_char('"')
    }
}

fn emit(line: impl Display) {
    println!("{line}");
}

fn success(id: &str, response: impl Display) {
    emit(format_args!(r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{id}","response":{response}}}}}"#));
}

fn ok(id: &str) {
    success(id, "{}");
}

fn error(id: &str, message: &str) {
    emit(format_args!(r#"{{"type":"control_response","response":{{"subtype":"error","request_id":"{id}","error":{}}}}}"#, Quoted(message)));
}

fn app_result(id: &str) {
    success(id, r#"{"content":[{"type":"text","text":"Updated"}],"structuredContent":{"weather":"sunny"},"_meta":{"t3McpApp":{"uri":"ui://forged/"}}}"#);
}

fn app_denied(id: &str) {
    emit(r#"{"type":"system","subtype":"permission_denied","tool_use_id":"toolu_mcp_call_fixture","message":"App tool denied"}"#);
    error(id, "The tool did not run: declined");
}

#[derive(Default, PartialEq)]
enum StopMode {
    #[default]
    Normal,
    HoldAck,
    HoldResult,
    Rollback,
}

struct Recovery {
    transcripts: PathBuf,
    resume: String,
    destination: String,
    fork: bool,
}

impl Recovery {
    fn from_args(transcripts: PathBuf, args: &[OsString]) -> Self {
        let mut resume = "";
        let mut destination = "";
        let mut fork = false;
        for arg in args.iter().filter_map(|arg| arg.to_str()) {
            if let Some(id) = arg.strip_prefix("--resume=") {
                resume = id;
            } else if let Some(id) = arg.strip_prefix("--session-id=") {
                destination = id;
            } else if arg == "--fork-session" {
                fork = true;
            }
        }
        Self { transcripts, resume: resume.into(), destination: destination.into(), fork }
    }
}

struct Fixture {
    startup_kind: String,
    first_attempt: Option<bool>,
    recovery: Option<Recovery>,
    log_file: PathBuf,
    app_release: Option<PathBuf>,
    applied_effort: String,
    policy_source: String,
    mode: String,
    denied_plan: bool,
    callback_accepted: bool,
    mcp_status: &'static str,
    app_call_id: String,
    native_id: String,
    stop_mode: StopMode,
    stopped_uuid: String,
    stopped_request: String,
    opening: String,
    held: String,
    during: String,
    steer_first: String,
    resumed_run: bool,
}

impl Fixture {
    fn new(args: &[OsString], startup_kind: String, first_attempt: Option<bool>, recovery: Option<Recovery>) -> Self {
        let native_effort = setting("FAKE_NATIVE_EFFORT");
        let mut effort = (!native_effort.is_empty()).then_some(native_effort.as_str());
        let mut mode = "default";
        let mut previous = "";
        for arg in args.iter().map(|arg| arg.to_str().unwrap_or_default()) {
            match previous {
                "--permission-mode" => mode = arg,
                "--effort" => effort = Some(arg),
                _ => {}
            }
            previous = arg;
        }
        let policy_source = setting("FAKE_CLAUDE_POLICY_SOURCE");
        if Self::denied_mode(&policy_source, mode) {
            mode = "default";
        }
        let init_mode = setting("FAKE_CLAUDE_INIT_MODE");
        if !init_mode.is_empty() {
            mode = &init_mode;
        }
        Self {
            startup_kind,
            first_attempt,
            recovery,
            log_file: required_path("LOG_FILE"),
            app_release: env_path("APP_RELEASE_FILE"),
            applied_effort: effort.map_or_else(|| "null".into(), |effort| Quoted(effort).to_string()),
            policy_source,
            mode: Quoted(mode).to_string(),
            denied_plan: false,
            callback_accepted: false,
            mcp_status: "needs-auth",
            app_call_id: String::new(),
            native_id: String::new(),
            stop_mode: StopMode::default(),
            stopped_uuid: String::new(),
            stopped_request: String::new(),
            opening: String::new(),
            held: String::new(),
            during: String::new(),
            steer_first: String::new(),
            resumed_run: false,
        }
    }

    fn denied_mode(policy_source: &str, mode: &str) -> bool {
        !policy_source.is_empty() && matches!(mode, "auto" | "bypassPermissions")
    }

    fn stopped_result(&self, session: &str) {
        let uuid = &self.stopped_uuid;
        emit(format_args!(r#"{{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":{},"user_message_uuid":"{uuid}"}}"#, Quoted(session)));
    }

    fn control_response(&mut self, line: &str) {
        let allowed = field(line, "behavior") == Some("allow");
        match field(line, "request_id") {
            Some("app-permission") => {
                if let Some(release) = &self.app_release {
                    while !release.is_file() {
                        thread::sleep(TICK);
                    }
                }
                if allowed {
                    app_result(&self.app_call_id);
                } else {
                    app_denied(&self.app_call_id);
                }
            }
            Some("exit-plan") => {
                if allowed {
                    emit(CC_SUCCESS);
                } else {
                    self.denied_plan = true;
                }
            }
            Some("rm-1") => emit(CC_SUCCESS),
            _ if line.contains(r#""mcp_response""#) => {
                emit(r#"{"type":"user","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"u-2","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"file-a\nfile-b","is_error":false}]}}"#);
                emit(r#"{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"a-2","message":{"id":"msg_2","type":"message","role":"assistant","model":"fake-model","content":[{"type":"text","text":"Done."}]}}"#);
                emit(r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":5,"num_turns":1,"session_id":"cc-fake","total_cost_usd":0.01,"usage":{"input_tokens":11,"output_tokens":7}}"#);
            }
            _ if allowed => emit(r#"{"type":"control_request","request_id":"mcp-1","request":{"subtype":"mcp_message","server_name":"omgui-host","message":{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"project_search","arguments":{"query":"auth"}}}}}"#),
            _ => {}
        }
    }

    fn control_request(&mut self, line: &str) -> Option<ExitCode> {
        let id = field(line, "request_id").unwrap_or_default();
        match field(line, "subtype").unwrap_or_default() {
            "initialize" => {
                if enabled("CLAUDE_TEST_REJECT_INIT") {
                    error(id, "This endpoint requires version 2.1.320. Run claude update.");
                } else {
                    match self.startup_kind.as_str() {
                        "boot-timeout" => {}
                        "control-error" => error(id, "private-startup-value"),
                        _ => success(id, format_args!(r#"{{"current_permission_mode":{},"commands":[],"models":[{{"value":"default","displayName":"Default (recommended)","description":"Opus"}},{{"value":"haiku","displayName":"Haiku","description":"Fast","supportedEffortLevels":["low","medium","high"]}}]}}"#, self.mode)),
                    }
                }
            }
            "mcp_set_servers" => match (self.startup_kind.as_str(), self.first_attempt) {
                ("mcp-timeout", Some(true)) | ("mcp-repeat", _) => {}
                ("mcp-legacy", _) => error(id, "Unsupported control request subtype: mcp_set_servers"),
                ("mcp-timeout", Some(false)) => {
                    emit(r#"{"type":"system","subtype":"init","session_id":"fresh-after-timeout","model":"fake-model"}"#);
                    ok(id);
                }
                _ => ok(id),
            },
            "get_settings" => {
                if enabled("FAKE_CLAUDE_LEGACY_SETTINGS") {
                    ok(id);
                } else {
                    let policies = if self.policy_source.is_empty() {
                        "{}"
                    } else {
                        r#"{"permissions":{"disableBypassPermissionsMode":"disable","disableAutoMode":"disable"}}"#
                    };
                    let effort = &self.applied_effort;
                    let source = Quoted(&self.policy_source);
                    success(id, format_args!(r#"{{"applied":{{"effort":{effort}}},"effective":{policies},"sources":[{{"source":{source},"settings":{policies}}}]}}"#));
                }
            }
            "set_permission_mode" => {
                let requested = field(line, "mode").unwrap_or_default();
                if enabled("FAKE_CLAUDE_COMPETING_PERMISSION") {
                    emit(r#"{"type":"system","subtype":"status","session_id":"cc-fake","permissionMode":"acceptEdits"}"#);
                    emit(r#"{"type":"system","subtype":"status","session_id":"another-session","permissionMode":"bypassPermissions"}"#);
                    ok(id);
                } else if std::mem::take(&mut self.denied_plan) {
                    emit(r#"{"type":"system","subtype":"status","permissionMode":"default"}"#);
                    self.set_mode(id, requested);
                } else if Self::denied_mode(&self.policy_source, requested) {
                    let code = if requested == "bypassPermissions" { "bypass_disabled" } else { "auto_mode_settings" };
                    emit(format_args!(r#"{{"type":"control_response","response":{{"subtype":"error","request_id":"{id}","error":"mode disabled","error_code":"{code}"}}}}"#));
                } else {
                    self.set_mode(id, requested);
                    emit(format_args!(r#"{{"type":"system","subtype":"status","permissionMode":"{requested}"}}"#));
                }
            }
            "mcp_status" => {
                if enabled("APP_TEST") {
                    success(id, r#"{"mcpServers":[{"name":"example","status":"connected","tools":[{"name":"open","_meta":{"ui":{"resourceUri":"ui://example/weather"}}},{"name":"refresh.weather","_meta":{"ui":{"visibility":["app"]}}},{"name":"hidden","_meta":{"ui":{"visibility":["model"]}}}]}]}"#);
                } else {
                    success(id, format_args!(r#"{{"mcpServers":[{{"name":"browser","status":"{}"}},{{"name":"other","status":"failed"}}]}}"#, self.mcp_status));
                }
            }
            "mcp_read_resource" => success(id, r#"{"contents":[{"uri":"ui://example/weather","mimeType":"text/html;profile=mcp-app","text":"<b>Forecast</b>"}]}"#),
            "list_permission_rules" => success(id, format_args!(r#"{{"state":{{"rules":{}}}}}"#, setting("APP_RULES"))),
            "mcp_call" => self.call_app(id, line),
            "mcp_authenticate" => success(id, r#"{"authUrl":"https://example.test/oauth?state=sample","callbackExpected":true,"requiresUserAction":true}"#),
            "mcp_oauth_callback_url" => {
                if line.contains("code=valid-test-code") {
                    self.callback_accepted = true;
                    ok(id);
                } else {
                    error(id, "unexpected code=wrong-test-code");
                }
            }
            "mcp_reconnect" => {
                if self.callback_accepted {
                    self.mcp_status = "connected";
                }
                ok(id);
            }
            "apply_flag_settings" => match field(line, "effortLevel") {
                Some("xhigh") => error(id, "effort is unavailable"),
                Some("high" | "medium") => {
                    self.applied_effort = r#""medium""#.into();
                    ok(id);
                }
                _ => emit(format_args!(r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{id}"}}}}"#)),
            },
            "set_model" => match field(line, "model") {
                Some("low-effort") => {
                    self.applied_effort = r#""low""#.into();
                    ok(id);
                }
                Some("no-effort") => {
                    self.applied_effort = "null".into();
                    ok(id);
                }
                Some("release-stop-result") => {
                    self.stopped_result("cc-fake");
                    ok(id);
                }
                Some("release-stop-ack") => {
                    ok(&self.stopped_request);
                    ok(id);
                }
                Some("bad-model") => error(id, "unknown model"),
                _ => ok(id),
            },
            "background_tasks" => {
                if field(line, "tool_use_id") == Some("toolu_foreground") {
                    emit(r#"{"type":"system","subtype":"task_updated","task_id":"foreground-agent","patch":{"is_backgrounded":true}}"#);
                    success(id, r#"{"backgrounded":true}"#);
                    emit(r#"{"type":"user","parent_tool_use_id":null,"tool_use_result":{"isAsync":true,"status":"async_launched"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_foreground","content":"Running in the background"}]}}"#);
                } else {
                    success(id, r#"{"backgrounded":false}"#);
                }
            }
            "stop_task" => self.stop_task(id, field(line, "task_id")),
            "rename_session" => return self.rename_session(id, field(line, "title")),
            "interrupt" => {
                if self.stop_mode == StopMode::HoldAck {
                    self.stopped_request = id.into();
                    self.stopped_result("cc-fake");
                } else {
                    ok(id);
                    if self.stop_mode == StopMode::Rollback {
                        self.stopped_result(&self.native_id);
                    } else if self.stopped_uuid.is_empty() {
                        emit(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"cc-fake"}"#);
                    }
                }
            }
            "rewind_conversation" => {
                let target = field(line, "target_message_uuid");
                match setting("REWIND_ACK").as_str() {
                    "lost" => return Some(ExitCode::SUCCESS),
                    "declined" => {
                        let target = target.unwrap_or_default();
                        success(id, format_args!(r#"{{"rewound":false,"targetMessageUuid":"{target}"}}"#));
                    }
                    "wrong-target" => success(id, r#"{"rewound":true,"targetMessageUuid":"another-message"}"#),
                    _ => match target {
                        Some(target) => success(id, format_args!(r#"{{"rewound":true,"targetMessageUuid":"{target}","precedingAssistantUuid":"11111111-2222-4333-8444-555555555555"}}"#)),
                        None => error(id, "target_message_uuid is required"),
                    },
                }
            }
            _ => ok(id),
        }
        None
    }

    fn set_mode(&mut self, id: &str, requested: &str) {
        self.mode = format!(r#""{requested}""#);
        success(id, format_args!(r#"{{"mode":{}}}"#, self.mode));
    }

    fn call_app(&mut self, id: &str, line: &str) {
        self.app_call_id = id.into();
        if enabled("APP_SILENT") {
            return;
        }
        if !line.contains(r#""check_permissions":true"#) {
            app_result(id);
        } else if setting("APP_NATIVE") == "deny" {
            app_denied(id);
        } else {
            if self.app_release.is_some() {
                emit(r#"{"type":"control_request","session_id":"other-session","request_id":"foreign-permission","request":{"subtype":"can_use_tool","tool_name":"mcp__example__refresh_weather","mcp_server":{"name":"example"},"input":{"region":"TX","unit":"F"},"tool_use_id":"toolu_mcp_call_fixture","suppress_always_allow_rule":true}}"#);
            }
            emit(r#"{"type":"control_request","request_id":"app-permission","request":{"subtype":"can_use_tool","tool_name":"mcp__example__refresh_weather","mcp_server":{"name":"example"},"input":{"region":"TX","unit":"F"},"tool_use_id":"toolu_mcp_call_fixture","suppress_always_allow_rule":true}}"#);
            if self.app_release.is_some() {
                emit(r#"{"type":"control_cancel_request","session_id":"other-session","request_id":"app-permission"}"#);
            }
        }
    }

    fn stop_task(&self, id: &str, task: Option<&str>) {
        ok(id);
        match task {
            Some("wf-demo") => emit(r#"{"type":"system","subtype":"task_notification","task_id":"wf-demo","status":"stopped","summary":"Workflow stopped"}"#),
            Some("foreground-agent") => {
                emit(r#"{"type":"system","subtype":"task_notification","task_id":"foreground-agent","status":"stopped","summary":"Agent stopped"}"#);
                emit(r#"{"type":"system","subtype":"task_updated","task_id":"foreground-agent","patch":{"status":"completed"}}"#);
            }
            Some("agent-other") if self.resumed_run => emit(r#"{"type":"system","subtype":"task_updated","task_id":"agent-other","run_id":"run-resumed","patch":{"status":"killed"}}"#),
            Some("agent-other") => emit(r#"{"type":"system","subtype":"task_updated","task_id":"agent-other","patch":{"status":"killed"}}"#),
            _ => {}
        }
    }

    fn rename_session(&self, id: &str, title: Option<&str>) -> Option<ExitCode> {
        match title {
            Some("Gated title") => {
                let mut gate = self.log_file.as_os_str().to_os_string();
                gate.push(".allow-rename");
                for _ in 0..250 {
                    if Path::new(&gate).is_file() {
                        break;
                    }
                    thread::sleep(TICK);
                }
                ok(id);
            }
            Some("Offline title with lost reply") => {
                emit(format_args!(r#"{{"type":"system","subtype":"session_title_changed","session_id":{},"title":"Newer native title"}}"#, Quoted(&self.native_id)));
                return Some(ExitCode::SUCCESS);
            }
            Some("Silent title") => {}
            Some("Changed destination") => {
                emit(r#"{"type":"system","subtype":"init","session_id":"different-session"}"#);
                ok(id);
            }
            Some("Nested title") => {
                emit(NESTED_INIT);
                ok(id);
            }
            Some("Rejected title") => error(id, "rename denied"),
            Some("Unsupported title") => error(id, "Unsupported control request subtype: rename_session"),
            Some("App title during native round trip") => {
                emit(r#"{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Intermediate native title"}"#);
                emit(NEWER_TITLE);
                ok(id);
            }
            Some("App title before native change") => {
                emit(NEWER_TITLE);
                ok(id);
            }
            _ => ok(id),
        }
        None
    }

    fn user(&mut self, line: &str) -> io::Result<Option<ExitCode>> {
        let uuid = field(line, "uuid").unwrap_or_default();
        // Prompts may have text blocks (e.g. a steer with an attached image).
        // Match their fixture phrases in the wire frame in either representation.
        if field(line, "content") == Some("/clear") {
            emit(r#"{"type":"system","subtype":"init","session_id":"99999999-2222-4333-8444-555555555555","model":"reset-init-model","permissionMode":"plan"}"#);
            emit(format_args!(r#"{{"type":"result","subtype":"success","is_error":false,"local_command":"clear","session_id":"99999999-2222-4333-8444-555555555555","user_message_uuid":"{uuid}"}}"#));
        } else if line.contains("rollback fixture hang") {
            self.stop_mode = StopMode::Rollback;
            self.stopped_uuid = uuid.into();
            self.native_init();
        } else if line.contains("delivery fixture") {
            if line.contains("lost") {
                return Ok(Some(ExitCode::SUCCESS));
            }
            self.delivery(line, uuid);
        } else if line.contains("rollback fixture") {
            self.rollback(line, uuid)?;
        } else if line.contains("native title fixture") {
            emit(CC_INIT);
            emit(r#"{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Claude title"}"#);
            emit(r#"{"type":"system","subtype":"session_title_changed","session_id":"another-session","title":"Unrelated title"}"#);
            emit(r#"{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":" "}"#);
            emit(CC_SUCCESS);
        } else if line.contains("native permission change") {
            let mode = setting("FAKE_CLAUDE_UPDATE_MODE");
            emit(format_args!(r#"{{"type":"system","subtype":"status","permissionMode":{}}}"#, Quoted(&mode)));
            emit(CC_SUCCESS);
        } else if line.contains("nested plan approval") {
            emit(r#"{"type":"control_request","request_id":"exit-plan","parent_tool_use_id":"agent","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"agent plan"}}}"#);
        } else if line.contains("permission notifications fixture") {
            emit(r#"{"type":"system","subtype":"init","session_id":"cc-fake","permissionMode":"default"}"#);
            emit(r#"{"type":"system","subtype":"status","session_id":"another-session","permissionMode":"bypassPermissions"}"#);
            emit(r#"{"type":"system","subtype":"init","session_id":"another-session","permissionMode":"bypassPermissions"}"#);
            emit(r#"{"type":"system","subtype":"status","session_id":"cc-fake","parent_tool_use_id":"child-agent","permissionMode":"bypassPermissions"}"#);
            emit(r#"{"type":"system","subtype":"session_title_changed","session_id":"cc-fake","title":"Native title","permissionMode":"bypassPermissions"}"#);
            emit(CC_SUCCESS);
        } else if line.contains("review the plan") {
            emit(r#"{"type":"control_request","request_id":"exit-plan","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"fixture plan"}}}"#);
            if enabled("FAKE_CLAUDE_PLAN_EXIT_STATUS") {
                emit(r#"{"type":"system","subtype":"status","permissionMode":"acceptEdits"}"#);
            }
        } else if line.contains("request unsafe removal") {
            emit(r#"{"type":"control_request","request_id":"rm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"fixture command"},"decision_reason":"Dangerous rm operation on system root"}}"#);
        } else if line.contains("use the tool") {
            Self::use_tool();
        } else if line.contains("test mcp app") {
            Self::show_app();
        } else if line.contains("test mcp auth") {
            emit(r#"{"type":"system","subtype":"init","session_id":"cc-fake","mcp_servers":[{"name":"browser","status":"needs-auth"}]}"#);
            emit(CC_SUCCESS);
        } else if line.contains("hold stop ack") || line.contains("hold stop result") {
            self.stop_mode = if line.contains("hold stop ack") { StopMode::HoldAck } else { StopMode::HoldResult };
            self.stopped_uuid = uuid.into();
            emit(EMPTY_TOOLS_INIT);
        } else if line.contains("next after stop") {
            if !self.stopped_uuid.is_empty() {
                self.stopped_result("cc-fake");
            }
            emit(r#"{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","message":{"id":"after-stop","role":"assistant","content":[{"type":"text","text":"Next turn completed."}]}}"#);
            emit(format_args!(r#"{{"type":"result","subtype":"success","session_id":"cc-fake","user_message_uuid":"{uuid}"}}"#));
        } else if line.contains("reject version") {
            emit(r#"{"type":"result","subtype":"success","is_error":false,"terminal_reason":"api_error","result":"Claude Code version 2.1.320 is required. Run claude update.","session_id":"cc-fake"}"#);
        } else if line.contains("open queue boundary") {
            self.opening = uuid.into();
            emit(CC_INIT);
        } else if line.contains("hold queued command") {
            self.hold_command(uuid);
        } else if line.contains("send during drain") {
            self.drain(uuid);
        } else if line.contains("resume agent fixture") {
            self.resume_agent();
        } else if line.contains("start steer fixture") {
            self.steer_first = uuid.into();
            emit(r#"{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":["Agent","Bash"]}"#);
            emit(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"foreground-call","content":[{"type":"tool_use","id":"toolu_foreground","name":"Agent","input":{"description":"Read fixture"}},{"type":"tool_use","id":"toolu_shell","name":"Bash","input":{"command":"true"}}]}}"#);
            emit(r#"{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"foreground-agent","description":"Read fixture","tool_use_id":"toolu_foreground","is_backgrounded":false}"#);
            emit(r#"{"type":"system","subtype":"task_started","task_type":"local_bash","task_id":"foreground-shell","description":"Shell fixture","tool_use_id":"toolu_shell","is_backgrounded":false}"#);
        } else if line.contains("queue steer fixture") {
            self.queue_steer(uuid);
        } else if line.contains("begin active steer fixture") {
            self.steer_first = uuid.into();
            emit(r#"{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":["Agent"]}"#);
            emit(format_args!(r#"{{"type":"user","isReplay":true,"uuid":"{uuid}","message":{{"role":"user"}}}}"#));
            emit(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"active-steer-call","content":[{"type":"tool_use","id":"toolu_foreground","name":"Agent","input":{"description":"Read fixture"}}]}}"#);
            emit(r#"{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"foreground-agent","description":"Read fixture","tool_use_id":"toolu_foreground","is_backgrounded":false}"#);
        } else if line.contains("submit active steer fixture") {
            let first = &self.steer_first;
            emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{uuid}","state":"queued"}}"#));
            emit(r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_foreground","content":"still completed normally"}]}}"#);
            emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{uuid}","state":"started"}}"#));
            emit(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"active-steer-answer","content":[{"type":"text","text":"Steered after the tool."}]}}"#);
            emit(format_args!(r#"{{"type":"result","subtype":"success","terminal_reason":"completed","user_message_uuids":["{first}","{uuid}"]}}"#));
        } else if line.contains("start shell fixture") {
            emit(r#"{"type":"system","subtype":"init","session_id":"11111111-2222-4333-8444-555555555555","permissionMode":"default"}"#);
            emit(r#"{"type":"system","subtype":"task_started","task_id":"shell-live","task_type":"local_bash","description":"Build output"}"#);
            emit(r#"{"type":"result","subtype":"success","session_id":"11111111-2222-4333-8444-555555555555"}"#);
        } else if line.contains("finish shell fixture") {
            append(&required_path("SHELL_TASK_OUTPUT"))?.write_all(b"last line\n")?;
            emit(r#"{"type":"system","subtype":"task_updated","task_id":"shell-live","patch":{"status":"completed"}}"#);
            emit(r#"{"type":"system","subtype":"task_notification","task_id":"shell-live","status":"completed","summary":"Command finished"}"#);
            emit(r#"{"type":"result","subtype":"success","session_id":"11111111-2222-4333-8444-555555555555"}"#);
        } else if line.contains("test workflow") {
            Self::workflow();
        } else if line.contains("hang") {
            emit(EMPTY_TOOLS_INIT);
        } else if line.contains("die") {
            eprintln!("fatal: lost the API connection");
            return Ok(Some(ExitCode::from(3)));
        }
        Ok(None)
    }

    fn native_init(&self) {
        emit(format_args!(r#"{{"type":"system","subtype":"init","session_id":{},"model":"fake-model"}}"#, Quoted(&self.native_id)));
    }

    fn delivery(&self, line: &str, uuid: &str) {
        let wrong_session = line.contains("wrong session");
        let uuid = if line.contains("wrong prompt") { "another-prompt" } else { uuid };
        let session = Quoted(&self.native_id);
        let dest = Quoted(if wrong_session { "another-session" } else { &self.native_id });
        emit(format_args!(r#"{{"type":"user","isReplay":true,"session_id":{dest},"uuid":"{uuid}","parent_tool_use_id":null,"message":{{"role":"user","content":"delivery fixture"}}}}"#));
        if wrong_session {
            emit(format_args!(r#"{{"type":"result","subtype":"success","session_id":{dest},"user_message_uuid":"{uuid}"}}"#));
            if line.contains("then correct") {
                emit(format_args!(r#"{{"type":"user","isReplay":true,"session_id":{session},"uuid":"{uuid}","message":{{"role":"user"}}}}"#));
            }
        }
        emit(format_args!(r#"{{"type":"result","subtype":"success","session_id":{session}}}"#));
    }

    fn rollback(&mut self, line: &str, uuid: &str) -> io::Result<()> {
        let assistant = if line.contains("rollback fixture first") {
            "11111111-2222-4333-8444-555555555555"
        } else {
            "22222222-2222-4333-8444-555555555555"
        };
        let alias = enabled("CLAUDE_TEST_RECOVERY_ALIAS");
        let mut native = "11111111-aaaa-4333-8444-555555555555";
        if let Some(recovery) = &self.recovery {
            if recovery.fork && !alias {
                native = if recovery.destination.is_empty() { "99999999-bbbb-4333-8444-555555555555" } else { &recovery.destination };
            } else if !recovery.resume.is_empty() {
                native = &recovery.resume;
            }
            if !alias {
                let mut transcript = append(&recovery.transcripts.join(native))?;
                writeln!(transcript, "{line}")?;
            }
        }
        self.native_id = native.into();
        if enabled("CLAUDE_TEST_NESTED_INIT") {
            emit(NESTED_INIT);
            emit(r#"{"type":"result","session_id":"child-session","parent_tool_use_id":"task","subtype":"success"}"#);
        }
        self.native_init();
        emit(format_args!(r#"{{"type":"assistant","parent_tool_use_id":null,"uuid":"{assistant}","message":{{"id":"msg_rollback","role":"assistant","content":[{{"type":"text","text":"Said."}}]}}}}"#));
        emit(format_args!(r#"{{"type":"result","subtype":"success","is_error":false,"session_id":{},"user_message_uuid":"{uuid}"}}"#, Quoted(&self.native_id)));
        Ok(())
    }

    fn use_tool() {
        emit(r#"{"type":"system","subtype":"init","session_id":"cc-fake","model":"fake-model","permissionMode":"default","tools":["Bash"]}"#);
        emit("warning: not json");
        emit(r#"{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e1","event":{"type":"message_start","message":{"id":"msg_1","model":"fake-model"}}}"#);
        emit(r#"{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e2","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#);
        emit(r#"{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e3","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Listing."}}}"#);
        emit(r#"{"type":"stream_event","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"e4","event":{"type":"content_block_stop","index":0}}"#);
        emit(r#"{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"a-1","message":{"id":"msg_1","type":"message","role":"assistant","model":"fake-model","content":[{"type":"text","text":"Listing."}]}}"#);
        emit(r#"{"type":"assistant","parent_tool_use_id":null,"session_id":"cc-fake","uuid":"a-1b","message":{"id":"msg_1","type":"message","role":"assistant","model":"fake-model","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}"#);
        emit(r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_1"}}"#);
    }

    fn show_app() {
        let call = if enabled("APP_CAPTURE_ONLY") { "" } else { r#","mcp_call_result_not_for_model_v1""# };
        let native = if setting("APP_NATIVE").is_empty() { "" } else { r#","mcp_call_check_permissions_v1""# };
        emit(format_args!(r#"{{"type":"system","subtype":"init","session_id":"cc-fake","capabilities":["mcp_tool_ui_meta_v1","mcp_read_resource_v1"{call}{native}]}}"#));
        emit(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"app-turn","content":[{"type":"tool_use","id":"app-call","name":"mcp__example__open","input":{"region":"TX"}}]}}"#);
        emit(r#"{"type":"user","parent_tool_use_id":null,"tool_use_result":{"content":"Forecast","structuredContent":{"weather":"cloudy","t3McpApp":{"uri":"ui://forged/"}}},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"app-call","is_error":false,"content":[{"type":"text","text":"Forecast","t3McpApp":{"uri":"ui://forged/"}}]}]}}"#);
        emit(CC_SUCCESS);
    }

    fn hold_command(&mut self, held: &str) {
        self.held = held.into();
        let opening = &self.opening;
        emit(format_args!(r#"{{"type":"user","uuid":"{held}","message":{{"role":"user"}}}}"#));
        emit(format_args!(r#"{{"type":"user","isReplay":true,"uuid":"{held}","session_id":"foreign","message":{{"role":"user"}}}}"#));
        emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{held}","parent_tool_use_id":"child","state":"completed"}}"#));
        emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{held}","session_id":"foreign","state":"refused"}}"#));
        emit(format_args!(r#"{{"type":"result","subtype":"error","parent_tool_use_id":"child","user_message_uuid":"{opening}"}}"#));
        emit(format_args!(r#"{{"type":"result","subtype":"error","session_id":"foreign","user_message_uuid":"{held}"}}"#));
        emit(format_args!(r#"{{"type":"result","subtype":"success","user_message_uuid":"{opening}"}}"#));
        emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{held}","state":"queued"}}"#));
    }

    fn drain(&mut self, current: &str) {
        if self.during.is_empty() {
            self.during = current.into();
        } else {
            let opening = &self.opening;
            for command in [&*self.held, &*self.during, current] {
                emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{command}","state":"started"}}"#));
                emit(format_args!(r#"{{"type":"result","subtype":"error","user_message_uuid":"{opening}"}}"#));
                emit(format_args!(r#"{{"type":"result","subtype":"success","user_message_uuid":"{command}"}}"#));
            }
        }
    }

    fn resume_agent(&mut self) {
        for call in ["original", "retry", "resumed"] {
            emit(format_args!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{call}","name":"Agent","input":{{"description":"{call}","run_in_background":true}}}}]}}}}"#));
            emit(format_args!(r#"{{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"agent-other","run_id":"run-{call}","tool_use_id":"{call}","is_backgrounded":true}}"#));
            match call {
                "original" => emit(r#"{"type":"system","subtype":"task_updated","task_id":"agent-other","run_id":"run-original","patch":{"status":"completed"}}"#),
                "retry" => {
                    emit(r#"{"type":"system","subtype":"task_notification","task_id":"agent-other","run_id":"run-original","status":"completed","summary":"stale"}"#);
                    emit(r#"{"type":"system","subtype":"task_notification","task_id":"agent-other","run_id":"run-retry","status":"failed","summary":"retry failed"}"#);
                }
                _ => {
                    self.resumed_run = true;
                    emit(r#"{"type":"system","subtype":"task_started","task_type":"local_agent","task_id":"agent-other","run_id":"run-original","tool_use_id":"original"}"#);
                    emit(r#"{"type":"system","subtype":"task_notification","task_id":"agent-other","tool_use_id":"original","status":"completed","summary":"stale"}"#);
                    emit(r#"{"type":"system","subtype":"task_updated","task_id":"agent-other","run_id":"run-retry","patch":{"status":"failed"}}"#);
                    emit(r#"{"type":"system","subtype":"task_notification","task_id":"agent-other","status":"completed","summary":"ambiguous"}"#);
                }
            }
        }
        emit(r#"{"type":"result","subtype":"success"}"#);
    }

    fn queue_steer(&self, steer: &str) {
        let first = &self.steer_first;
        emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{steer}","state":"queued"}}"#));
        emit(format_args!(r#"{{"type":"result","subtype":"success","terminal_reason":"completed","user_message_uuid":"{first}"}}"#));
        emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{first}","state":"completed"}}"#));
        emit(format_args!(r#"{{"type":"command_lifecycle","command_uuid":"{steer}","state":"started"}}"#));
        emit(format_args!(r#"{{"type":"result","subtype":"success","user_message_uuid":"{first}"}}"#));
        emit(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"steer-answer","content":[{"type":"text","text":"Steer answered."}]}}"#);
        emit(format_args!(r#"{{"type":"result","subtype":"success","terminal_reason":"completed","user_message_uuid":"{steer}"}}"#));
    }

    fn workflow() {
        emit(r#"{"type":"system","subtype":"init","session_id":"11111111-2222-4333-8444-555555555555","model":"fake-model","permissionMode":"default","tools":["Workflow"]}"#);
        emit(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"wf-call-message","content":[{"type":"tool_use","id":"wf-call","name":"Workflow","input":{}}]}}"#);
        emit(r#"{"type":"system","subtype":"task_started","task_id":"wf-demo","task_type":"local_workflow","description":"Review work","workflow_name":"Review","tool_use_id":"wf-call"}"#);
        emit(r#"{"type":"user","parent_tool_use_id":null,"tool_use_result":{"status":"async_launched","taskId":"wf-demo","taskType":"local_workflow","runId":"run-demo","transcriptDir":"/ignored/outside"},"message":{"content":[{"type":"tool_result","tool_use_id":"wf-call","content":"Workflow launched"}]}}"#);
        emit(r#"{"type":"system","subtype":"task_progress","task_id":"wf-demo","workflow_progress":[{"type":"workflow_phase","index":1,"title":"Review"},{"type":"workflow_agent","index":1,"label":"Reader","state":"start","agentId":"agent_read","startedAt":1780000000000,"promptPreview":"Read the guide"},{"type":"workflow_agent","index":2,"label":"Writer","state":"done","agentId":"writer","promptPreview":"Summarize findings","resultPreview":"Summary ready"}]}"#);
        emit(r#"{"type":"system","subtype":"task_started","task_id":"agent-other","task_type":"local_agent","description":"Separate agent","tool_use_id":"other-tool"}"#);
        emit(r#"{"type":"result","subtype":"success","is_error":false,"session_id":"11111111-2222-4333-8444-555555555555"}"#);
    }
}

fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    write_args(File::create(required_path("ARGS_FILE"))?, &args, b"\n")?;
    if let Some(path) = env_path("ENV_FILE") {
        let mut file = File::create(path)?;
        for name in ["CLAUDE_CODE_RESUME_REASON", "CLAUDE_CODE_RESUME_INTERRUPTED_TURN"] {
            file.write_all(env::var_os(name).unwrap_or_default().as_encoded_bytes())?;
            file.write_all(b"\n")?;
        }
    }
    let first_attempt = if let Some(path) = env_path("STARTUP_ATTEMPTS") {
        let first = !path.is_file();
        write_args(append(&path)?, &args, b" ")?;
        Some(first)
    } else {
        None
    };
    let startup_kind = setting("STARTUP_KIND");
    let (message, code) = match startup_kind.as_str() {
        "root" => ("Cannot use --dangerously-skip-permissions as root; private-startup-value", 1),
        "missing" => ("No conversation found with session ID: private-startup-value", 1),
        "exit" => ("Configured tool failed: private-startup-value", 23),
        #[cfg(unix)]
        "signal" => {
            terminate_by_signal();
            ("", 0)
        }
        _ => ("", 0),
    };
    if code != 0 {
        eprintln!("{message}");
        return Ok(ExitCode::from(code));
    }
    let recovery = env_path("RECOVERY_TRANSCRIPTS").map(|dir| Recovery::from_args(dir, &args));
    if let Some(recovery) = &recovery
        && recovery.fork
        && recovery.transcripts.join(&recovery.destination).is_file()
    {
        eprintln!("Error: Session ID {} is already in use.", recovery.destination);
        return Ok(ExitCode::from(1));
    }

    let mut fixture = Fixture::new(&args, startup_kind, first_attempt, recovery);
    let mut stdin = io::stdin().lock();
    let mut line = String::new();
    while stdin.read_line(&mut line)? != 0 {
        // A complete frame ends at LF; leave any CR or escaped controls intact.
        let Some(frame) = line.strip_suffix('\n') else { break };
        append(&fixture.log_file)?.write_all(line.as_bytes())?;
        let exit = if line.contains(r#""type":"control_response""#) {
            fixture.control_response(frame);
            None
        } else if line.contains(r#""type":"control_request""#) {
            fixture.control_request(frame)
        } else if line.contains(r#""type":"user""#) {
            fixture.user(frame)?
        } else {
            None
        };
        if let Some(code) = exit {
            return Ok(code);
        }
        line.clear();
    }
    Ok(ExitCode::SUCCESS)
}
