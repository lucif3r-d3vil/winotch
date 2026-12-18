//! Claude Code agents. `winotch.exe hook` is registered as a Claude Code hook; it records session
//! status in %USERPROFILE%\.claude\winotch and, for PermissionRequest, waits briefly for an
//! Allow / Deny click in the notch before falling back to the normal terminal prompt.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::state::{self, Agent, AgentState, Approval, AskKind, Banner, Question};
use crate::util;

/// How long a permission request waits for a click in the notch before handing back to the terminal.
const APPROVAL_WAIT: Duration = Duration::from_secs(25);
/// Claude's questions wait longer: nothing else is happening until they are answered.
const QUESTION_WAIT: Duration = Duration::from_secs(300);
/// After Claude finishes, the notch offers a reply box for this long.
pub const REPLY_WAIT: Duration = Duration::from_secs(120);

pub fn dir() -> PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".claude").join("winotch")
}

fn sessions_dir() -> PathBuf { dir().join("sessions") }
fn approvals_dir() -> PathBuf { dir().join("approvals") }

fn project_name(cwd: &str) -> String {
    let p = cwd.trim_end_matches(['\\', '/']);
    p.rsplit(['\\', '/']).next().filter(|s| !s.is_empty()).unwrap_or("Claude Code").to_string()
}

fn winotch_running() -> bool {
    use windows::core::w;
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Winotch.SingleInstance")).is_ok() }
}

/// Is a terminal or editor (where Claude Code runs) the active window?
fn at_terminal() -> bool {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    const TERMINALS: [&str; 16] = ["windowsterminal.exe", "openconsole.exe", "conhost.exe", "cmd.exe", "powershell.exe", "pwsh.exe",
        "code.exe", "cursor.exe", "windsurf.exe", "wezterm-gui.exe", "alacritty.exe", "warp.exe", "mintty.exe", "tabby.exe", "hyper.exe", "claude.exe"];
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok { return false; }
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        TERMINALS.iter().any(|t| path.ends_with(&format!("\\{t}")))
    }
}

fn write_session(session: &str, project: &str, st: &str, msg: &str) {
    let _ = std::fs::create_dir_all(sessions_dir());
    let v = json!({ "project": project, "state": st, "message": util::truncate(msg, 220), "updated": util::unix_now() });
    let _ = std::fs::write(sessions_dir().join(format!("{session}.json")), v.to_string());
}

fn summarize(tool: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match tool {
        "Bash" | "PowerShell" => s("command"),
        "Write" | "Edit" | "Read" | "NotebookEdit" => s("file_path"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        _ => input.as_object().and_then(|o| o.values().find_map(|v| v.as_str().map(String::from))).unwrap_or_default(),
    }
}

/// Entry point for `winotch.exe hook`. Must never block Claude Code for long or print anything
/// except a single JSON object.
pub fn hook_main() -> i32 {
    let mut raw = Vec::new();
    if std::io::stdin().read_to_end(&mut raw).is_err() { return 0; }
    let input = String::from_utf8_lossy(&raw);
    let Ok(v) = serde_json::from_str::<Value>(input.trim_start_matches('\u{feff}')) else {
        util::log(&format!("hook: unreadable input ({} bytes)", input.len()));
        return 0;
    };
    let g = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let session = g("session_id");
    if session.is_empty() { return 0; }
    let project = project_name(&g("cwd"));
    match g("hook_event_name").as_str() {
        "UserPromptSubmit" => write_session(&session, &project, "working", &g("prompt")),
        "Notification" => {
            // permission prompts are handled by PermissionRequest; idle reminders mean "your turn"
            let kind = g("notification_type");
            let st = if kind == "idle_prompt" { "done" } else { "needs" };
            write_session(&session, &project, st, &g("message"));
        }
        "Stop" => return stop(&session, &project, &v),
        "PreToolUse" if g("tool_name") == "AskUserQuestion" => return question(&session, &project, &v),
        "SessionEnd" => { let _ = std::fs::remove_file(sessions_dir().join(format!("{session}.json"))); }
        "PermissionRequest" => return permission(&session, &project, &v),
        _ => {}
    }
    0
}

/// Post a request to the notch and wait for an answer. Returns None if there was no answer in
/// time, the notch is not running, or the user went back to the terminal (which then asks as usual).
fn ask(req: Value, wait: Duration) -> Option<String> {
    if !winotch_running() || at_terminal() { return None; }
    let id = format!("{}-{}", util::unix_now(), std::process::id());
    let _ = std::fs::create_dir_all(approvals_dir());
    let reqf = approvals_dir().join(format!("{id}.json"));
    let ansf = approvals_dir().join(format!("{id}.answer"));
    let mut req = req;
    req["expires"] = json!(util::unix_now() + wait.as_secs());
    let _ = std::fs::write(&reqf, req.to_string());
    let start = Instant::now();
    let mut answer = None;
    while start.elapsed() < wait {
        if let Ok(a) = std::fs::read_to_string(&ansf) { answer = Some(a.trim().to_string()); break; }
        if !reqf.exists() { break; }
        // came back to the terminal: stop waiting so the normal prompt shows right away
        if start.elapsed() > Duration::from_millis(600) && at_terminal() { break; }
        std::thread::sleep(Duration::from_millis(150));
    }
    let _ = std::fs::remove_file(&reqf);
    let _ = std::fs::remove_file(&ansf);
    answer
}

fn emit(v: Value) {
    let mut so = std::io::stdout();
    let _ = so.write_all(v.to_string().as_bytes());
    let _ = so.flush();
}

fn permission(session: &str, project: &str, v: &Value) -> i32 {
    let tool = v.get("tool_name").and_then(|t| t.as_str()).unwrap_or("a tool").to_string();
    // questions are answered through PreToolUse (see `question`), never as a plain Allow / Deny
    if tool == "AskUserQuestion" || tool == "ExitPlanMode" { return 0; }
    let detail = summarize(&tool, v.get("tool_input").unwrap_or(&Value::Null));
    write_session(session, project, "needs", &format!("Wants to use {tool}: {detail}"));
    let req = json!({ "kind": "permission", "project": project, "tool": tool, "detail": util::truncate(&detail, 300), "session": session });
    let answer = ask(req, APPROVAL_WAIT);
    let decision = match answer.as_deref() {
        Some("allow") => json!({ "behavior": "allow" }),
        Some("deny") => json!({ "behavior": "deny", "message": "Denied from Winotch" }),
        _ => return 0, // no click: normal terminal prompt
    };
    write_session(session, project, "working", &format!("{} {tool}", if answer.as_deref() == Some("allow") { "Allowed" } else { "Denied" }));
    emit(json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } }));
    0
}

/// PreToolUse for AskUserQuestion: show the choices in the notch and hand the picks back to Claude.
fn question(session: &str, project: &str, v: &Value) -> i32 {
    let input = v.get("tool_input").cloned().unwrap_or(Value::Null);
    let Some(qs) = input.get("questions").and_then(|q| q.as_array()).filter(|q| !q.is_empty()) else { return 0 };
    let first = qs[0].get("question").and_then(|x| x.as_str()).unwrap_or("Claude has a question");
    write_session(session, project, "needs", first);
    let req = json!({ "kind": "question", "project": project, "tool": "AskUserQuestion", "detail": first, "session": session, "questions": qs });
    let Some(ans) = ask(req, QUESTION_WAIT) else { return 0 };
    let Ok(answers) = serde_json::from_str::<Value>(&ans) else { return 0 };
    if !answers.is_object() { return 0; }
    let mut updated = input.clone();
    updated["answers"] = answers;
    write_session(session, project, "working", "Answered from Winotch");
    emit(json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": updated } }));
    0
}

/// Stop: offer a reply box in the notch for a little while; a reply makes Claude carry on.
fn stop(session: &str, project: &str, v: &Value) -> i32 {
    let last = v.get("last_assistant_message").and_then(|x| x.as_str()).unwrap_or("").to_string();
    write_session(session, project, "done", if last.is_empty() { "Finished \u{2014} your turn" } else { &last });
    // opt-in (tray menu): Claude Code can't tell hooks whether a run is interactive, and a scripted
    // `claude -p` run must never sit waiting. Scripts can also set WINOTCH_NO_REPLY=1.
    if std::env::var_os("WINOTCH_NO_REPLY").is_some() || !reply_enabled() { return 0; }
    let req = json!({ "kind": "reply", "project": project, "tool": "", "detail": util::truncate(&last, 400), "session": session });
    let Some(ans) = ask(req, REPLY_WAIT) else { return 0 };
    let text = serde_json::from_str::<Value>(&ans).ok().and_then(|a| a.get("text").and_then(|t| t.as_str()).map(String::from)).unwrap_or_default();
    if text.trim().is_empty() { return 0; }
    write_session(session, project, "working", &text);
    emit(json!({ "decision": "block", "reason": format!("The user replied from the Winotch notch (treat this as their next message): {text}") }));
    0
}

fn reply_enabled() -> bool {
    std::fs::read_to_string(util::data_dir().join("settings.json")).ok()
        .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v.get("claude_reply").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// Called by the UI when Allow / Deny is clicked.
pub fn answer(id: &str, allow: bool) { answer_raw(id, if allow { "allow" } else { "deny" }); }

/// Answer any request; `payload` is the raw answer the hook reads.
pub fn answer_raw(id: &str, payload: &str) {
    let _ = std::fs::write(approvals_dir().join(format!("{id}.answer")), payload);
    state::with(|st| st.approvals.retain(|a| a.id != id));
    util::wake();
}

pub fn hooks_installed() -> bool {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    std::fs::read_to_string(PathBuf::from(home).join(".claude").join("settings.json"))
        .map(|s| s.contains("winotch")).unwrap_or(false)
}

pub fn spawn() {
    std::thread::spawn(|| {
        let mut last_states: HashMap<String, AgentState> = HashMap::new();
        let mut first = true;
        let mut tick = 0u32;
        loop {
            let mut agents = Vec::new();
            if let Ok(rd) = std::fs::read_dir(sessions_dir()) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) != Some("json") { continue; }
                    let Ok(txt) = std::fs::read_to_string(&p) else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&txt) else { continue };
                    let updated = v.get("updated").and_then(|x| x.as_u64()).unwrap_or(0);
                    if util::unix_now().saturating_sub(updated) > 8 * 3600 { let _ = std::fs::remove_file(&p); continue; }
                    let st = match v.get("state").and_then(|x| x.as_str()) { Some("working") => AgentState::Working, Some("needs") => AgentState::Needs, _ => AgentState::Done };
                    agents.push(Agent {
                        session: p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string(),
                        project: v.get("project").and_then(|x| x.as_str()).unwrap_or("Claude Code").to_string(),
                        state: st,
                        msg: v.get("message").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                        updated,
                    });
                }
            }
            agents.sort_by(|a, b| b.updated.cmp(&a.updated));

            let mut approvals = Vec::new();
            if let Ok(rd) = std::fs::read_dir(approvals_dir()) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) != Some("json") { continue; }
                    let Ok(v) = std::fs::read_to_string(&p).map(|t| serde_json::from_str::<Value>(&t).unwrap_or(Value::Null)) else { continue };
                    let g = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let kind = match g("kind").as_str() {
                        "question" => AskKind::Question(v.get("questions").and_then(|q| q.as_array()).map(|qs| qs.iter().map(|q| {
                            let s = |k: &str| q.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                            Question {
                                text: s("question"), header: s("header"),
                                multi: q.get("multiSelect").and_then(|m| m.as_bool()).unwrap_or(false),
                                options: q.get("options").and_then(|o| o.as_array()).map(|os| os.iter().map(|o| (
                                    o.get("label").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                                    o.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                                )).collect()).unwrap_or_default(),
                            }
                        }).collect()).unwrap_or_default()),
                        "reply" => AskKind::Reply,
                        _ => AskKind::Permission,
                    };
                    let expires = v.get("expires").and_then(|x| x.as_u64()).unwrap_or(u64::MAX);
                    if expires < util::unix_now() { continue; }
                    approvals.push(Approval { id: p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string(), project: g("project"), tool: g("tool"), detail: g("detail"), kind, expires });
                }
            }

            let mut peek = None;
            for a in &agents {
                let prev = last_states.insert(a.session.clone(), a.state);
                if !first && prev != Some(a.state) && a.state == AgentState::Done { peek = Some(a.clone()); }
            }
            first = false;
            // forget sessions that ended, so a new session with the same id still announces "Finished"
            last_states.retain(|k, _| agents.iter().any(|a| &a.session == k));
            if tick % 20 == 0 { let h = hooks_installed(); state::with(|st| st.hooks_installed = h); }
            tick += 1;

            let changed = state::with(|st| {
                let ch = st.agents.len() != agents.len() || st.approvals.len() != approvals.len()
                    || st.agents.iter().zip(&agents).any(|(x, y)| x.session != y.session || x.state != y.state || x.msg != y.msg);
                st.agents = agents;
                st.approvals = approvals;
                if let Some(a) = peek.clone() { if !st.focus { st.banner = Some((Banner::Agent(a), Instant::now())); } }
                ch
            });
            if changed || peek.is_some() { util::wake(); }
            std::thread::sleep(Duration::from_millis(400));
        }
    });
}
