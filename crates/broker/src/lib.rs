//! The permission broker: the only path from a requested action to its
//! execution (plan section 8).
//!
//! `decide` classifies a request with an in-memory policy lookup (no disk,
//! no network) and returns `Allowed` with a `Permit`, `NeedsApproval` with
//! a ticket, or `Denied`. A `Permit` can only be made here, and `execute`
//! is the only function that runs actions, so nothing reaches `actions`
//! without a decision. Approvals resolve only through `respond`, which
//! aiosd calls only for `approval.respond` on the shell's approval socket.
//! Every decision and every outcome is appended to the audit log.
//!
//! The audit log is a hash chain: each line carries `prev`, the SHA-256 of
//! the line before it, so an edited, removed or reordered line breaks the
//! chain at that point (`verify_chain`). An approval nobody answers
//! expires (default 5 minutes) instead of holding its task forever.

use actions::{Action, Context, Output, ParseError};
use protocol::Risk;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Debug, Clone, PartialEq)]
pub struct ActionRequest {
    pub task_id: String,
    pub step_id: String,
    pub action: String,
    pub args: Value,
}

/// Proof that the broker allowed this exact request. Not constructible
/// outside this crate.
#[derive(Debug)]
pub struct Permit {
    req: ActionRequest,
    action: Action,
}

impl Permit {
    pub fn request(&self) -> &ActionRequest {
        &self.req
    }
}

pub struct Ticket {
    pub approval_id: String,
    pub risk: Risk,
    req: ActionRequest,
    action: Option<Action>,
    rx: oneshot::Receiver<bool>,
}

pub enum Decision {
    Allowed(Permit),
    NeedsApproval(Ticket),
    Denied(String),
}

/// Action name prefixes that are always denied: shell execution, raw
/// network access, writes outside the notes directory.
const NEVER_PREFIXES: &[&str] = &[
    "shell.",
    "exec",
    "process.",
    "system.",
    "fs.write",
    "fs.delete",
    "fs.move",
    "net.",
    "http.",
    "socket.",
];

/// Where the audit log goes.
pub enum AuditSink {
    File(PathBuf),
    Memory(Mutex<Vec<String>>),
}

/// `prev` of the first line of a new log.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
/// The log moves to `<audit>.1` past this size (the chain continues there).
pub const AUDIT_ROTATE_BYTES: u64 = 4 * 1024 * 1024;
/// How long an approval waits for the user.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Hex SHA-256 of one audit line (without its newline).
pub fn line_hash(line: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, line.as_bytes());
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Check the chain of consecutive audit lines: every line's `prev` must be
/// the hash of the line before it (the first line's `prev` is not checked,
/// since older lines may have been rotated away). Returns the number of
/// lines checked, or the 1-based number of the first line that breaks it.
pub fn verify_chain<'a>(
    lines: impl IntoIterator<Item = &'a str>,
) -> Result<usize, (usize, String)> {
    let mut prev: Option<String> = None;
    let mut n = 0;
    for (i, line) in lines.into_iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line).map_err(|e| (i + 1, format!("not JSON: {e}")))?;
        let claimed = v.get("prev").and_then(Value::as_str).unwrap_or("");
        if let Some(p) = &prev {
            if claimed != p {
                return Err((i + 1, "prev does not match the line before".into()));
            }
        }
        prev = Some(line_hash(line));
        n += 1;
    }
    Ok(n)
}

/// The open audit file and the chain head. The file stays open between
/// lines (append mode), and is reopened after a write error or rotation.
struct AuditState {
    file: Option<std::fs::File>,
    prev: String,
    bytes: u64,
}

impl AuditState {
    /// Continue the chain of an existing log (or of its rotated part).
    fn resume(path: &Path) -> AuditState {
        let last_line = |p: &Path| -> Option<String> {
            let text = std::fs::read_to_string(p).ok()?;
            text.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(str::to_string)
        };
        let rotated = rotated_path(path);
        let prev = last_line(path)
            .or_else(|| last_line(&rotated))
            .map(|l| line_hash(&l))
            .unwrap_or_else(|| GENESIS.to_string());
        let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        AuditState {
            file: None,
            prev,
            bytes,
        }
    }
}

fn rotated_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".1");
    PathBuf::from(s)
}

struct Pending {
    task_id: String,
    tx: oneshot::Sender<bool>,
}

pub struct Broker {
    ctx: Context,
    audit: AuditSink,
    audit_state: Mutex<AuditState>,
    pending: Mutex<HashMap<String, Pending>>,
    unknown: Risk,
    approval_timeout: Duration,
}

/// The policy table. Pure: no I/O. `unknown` is the risk of actions that
/// are not in the table (`[policy] default`, `ask` or `never`).
pub fn classify(
    name: &str,
    args: &Value,
    read_roots: &[PathBuf],
    unknown: Risk,
) -> Result<(Risk, Option<Action>), String> {
    // Case and stray spaces do not get a name past the list ("Shell.exec").
    let lower = name.trim().to_ascii_lowercase();
    if NEVER_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return Ok((Risk::Never, None));
    }
    match Action::parse(name, args) {
        Ok(action) => {
            let risk = match &action {
                Action::WebSearch { .. }
                | Action::MediaPlay { .. }
                | Action::NotesCreate { .. } => Risk::Free,
                // Section 8: every app launch is asked for.
                Action::AppLaunch { .. } => Risk::Ask,
                Action::FsRead { path } => {
                    if actions::fsread::lexically_inside(read_roots, path).is_some() {
                        Risk::Free
                    } else {
                        Risk::Never
                    }
                }
            };
            Ok((risk, Some(action)))
        }
        // Unlisted actions need approval (and have no implementation).
        Err(ParseError::Unknown(_)) => Ok((unknown, None)),
        Err(e @ ParseError::BadArgs(_)) => Err(e.to_string()),
    }
}

fn risk_str(r: Risk) -> &'static str {
    match r {
        Risk::Free => "free",
        Risk::Ask => "ask",
        Risk::Never => "never",
    }
}

impl Broker {
    pub fn new(ctx: Context, audit: AuditSink) -> Broker {
        let state = match &audit {
            AuditSink::File(path) => AuditState::resume(path),
            AuditSink::Memory(_) => AuditState {
                file: None,
                prev: GENESIS.to_string(),
                bytes: 0,
            },
        };
        Broker {
            ctx,
            audit,
            audit_state: Mutex::new(state),
            pending: Mutex::new(HashMap::new()),
            unknown: Risk::Ask,
            approval_timeout: APPROVAL_TIMEOUT,
        }
    }

    /// How long an approval waits before it expires (default 5 minutes).
    pub fn with_approval_timeout(mut self, timeout: Duration) -> Broker {
        self.approval_timeout = timeout;
        self
    }

    /// Risk for actions not in the policy table (default `Ask`). `Free`
    /// is not accepted and falls back to `Ask`.
    pub fn with_unknown_risk(mut self, risk: Risk) -> Broker {
        self.unknown = if risk == Risk::Never {
            Risk::Never
        } else {
            Risk::Ask
        };
        self
    }

    pub fn context(&self) -> &Context {
        &self.ctx
    }

    fn log(&self, req: &ActionRequest, decision: &str, outcome: &str) {
        let Ok(mut st) = self.audit_state.lock() else {
            eprintln!("broker: audit state poisoned");
            return;
        };
        let line = json!({
            "ts": tracer::now_ns(),
            "unix_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            "task_id": req.task_id,
            "step_id": req.step_id,
            "action": req.action,
            "args": req.args,
            "decision": decision,
            "outcome": outcome,
            "prev": st.prev,
        })
        .to_string();
        match &self.audit {
            AuditSink::File(path) => {
                if st.bytes > AUDIT_ROTATE_BYTES {
                    st.file = None;
                    if let Err(e) = std::fs::rename(path, rotated_path(path)) {
                        eprintln!("broker: cannot rotate audit log: {e}");
                    }
                    st.bytes = 0;
                }
                if st.file.is_none() {
                    st.file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .inspect_err(|e| {
                            eprintln!("broker: cannot open audit log {}: {e}", path.display())
                        })
                        .ok();
                }
                let written = st
                    .file
                    .as_mut()
                    .map(|f| f.write_all(format!("{line}\n").as_bytes()));
                match written {
                    Some(Ok(())) => {
                        st.bytes += line.len() as u64 + 1;
                        st.prev = line_hash(&line);
                    }
                    Some(Err(e)) => {
                        eprintln!("broker: cannot write audit log {}: {e}", path.display());
                        st.file = None;
                    }
                    None => {}
                }
            }
            AuditSink::Memory(lines) => {
                if let Ok(mut l) = lines.lock() {
                    st.prev = line_hash(&line);
                    l.push(line);
                }
            }
        }
    }

    /// Raw audit lines, oldest first (rotated part included for a file).
    pub fn audit_raw(&self) -> Vec<String> {
        match &self.audit {
            AuditSink::Memory(lines) => lines.lock().map(|l| l.clone()).unwrap_or_default(),
            AuditSink::File(path) => {
                let mut out: Vec<String> = Vec::new();
                for p in [rotated_path(path), path.clone()] {
                    if let Ok(t) = std::fs::read_to_string(p) {
                        out.extend(t.lines().map(str::to_string));
                    }
                }
                out
            }
        }
    }

    /// Audit lines (only for the in-memory sink; tests).
    pub fn audit_lines(&self) -> Vec<Value> {
        match &self.audit {
            AuditSink::Memory(lines) => lines
                .lock()
                .map(|l| {
                    l.iter()
                        .filter_map(|s| serde_json::from_str(s).ok())
                        .collect()
                })
                .unwrap_or_default(),
            AuditSink::File(path) => std::fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .filter_map(|s| serde_json::from_str(s).ok())
                .collect(),
        }
    }

    /// Decide on a request. The decision itself is an in-memory lookup;
    /// the audit line is written after it is made.
    pub fn decide(&self, req: ActionRequest) -> Decision {
        let decision = classify(&req.action, &req.args, &self.ctx.read_roots, self.unknown);
        match decision {
            Err(reason) => {
                self.log(&req, "denied", &format!("invalid: {reason}"));
                Decision::Denied(reason)
            }
            Ok((Risk::Never, _)) => {
                let reason = format!("{} is never allowed", req.action);
                self.log(&req, "denied", "policy: never");
                Decision::Denied(reason)
            }
            Ok((Risk::Free, Some(action))) => {
                self.log(&req, "allowed", "pending");
                Decision::Allowed(Permit { req, action })
            }
            Ok((risk, action)) => {
                let approval_id = uuid::Uuid::new_v4().to_string();
                let (tx, rx) = oneshot::channel();
                if let Ok(mut p) = self.pending.lock() {
                    p.insert(
                        approval_id.clone(),
                        Pending {
                            task_id: req.task_id.clone(),
                            tx,
                        },
                    );
                }
                self.log(
                    &req,
                    "needs_approval",
                    &format!("approval_id {approval_id} risk {}", risk_str(risk)),
                );
                Decision::NeedsApproval(Ticket {
                    approval_id,
                    risk,
                    req,
                    action,
                    rx,
                })
            }
        }
    }

    /// Wait for the user's answer to a ticket.
    pub async fn wait(&self, ticket: Ticket) -> Result<Permit, String> {
        let Ok(answer) = tokio::time::timeout(self.approval_timeout, ticket.rx).await else {
            // Nobody answered: withdraw it so a late click cannot run it.
            if let Ok(mut p) = self.pending.lock() {
                p.remove(&ticket.approval_id);
            }
            self.log(&ticket.req, "expired", "not run");
            return Err(format!(
                "no answer within {} s, so it was not run",
                self.approval_timeout.as_secs()
            ));
        };
        let req = ticket.req;
        match answer {
            Ok(true) => match ticket.action {
                Some(action) => {
                    self.log(&req, "approved", "pending");
                    Ok(Permit { req, action })
                }
                None => {
                    self.log(&req, "approved", "error: no such action");
                    Err(format!("{} is not an action AiOS has", req.action))
                }
            },
            Ok(false) => {
                self.log(&req, "denied_by_user", "not run");
                Err("you denied this action".into())
            }
            Err(_) => {
                self.log(&req, "revoked", "not run");
                Err("approval was withdrawn".into())
            }
        }
    }

    /// Answer a pending approval. Only aiosd's approval socket calls this.
    pub fn respond(&self, task_id: &str, approval_id: &str, allow: bool) -> bool {
        let Ok(mut p) = self.pending.lock() else {
            return false;
        };
        match p.get(approval_id) {
            Some(pending) if pending.task_id == task_id => {}
            _ => return false,
        }
        match p.remove(approval_id) {
            Some(pending) => pending.tx.send(allow).is_ok(),
            None => false,
        }
    }

    /// Revoke every pending approval of a task (on cancel).
    pub fn cancel_task(&self, task_id: &str) {
        if let Ok(mut p) = self.pending.lock() {
            p.retain(|_, v| v.task_id != task_id);
        }
    }

    pub fn pending_approvals(&self) -> usize {
        self.pending.lock().map(|p| p.len()).unwrap_or(0)
    }

    /// Run an allowed action. The only caller of `actions::execute`.
    pub async fn execute(&self, permit: Permit) -> Result<Output, String> {
        let result = actions::execute(&self.ctx, &permit.action).await;
        match &result {
            Ok(out) => self.log(&permit.req, "executed", &format!("ok: {}", out.summary)),
            Err(e) => self.log(&permit.req, "executed", &format!("error: {e}")),
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use actions::SearchProvider;

    fn broker(name: &str) -> (Broker, PathBuf) {
        let base = std::env::temp_dir().join(format!("aios-broker-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("user")).unwrap();
        std::fs::create_dir_all(base.join("notes")).unwrap();
        std::fs::write(base.join("user/todo.txt"), "milk").unwrap();
        std::fs::write(base.join("secret.txt"), "secret").unwrap();
        let ctx = Context {
            notes_dir: base.join("notes"),
            read_roots: vec![base.join("user")],
            launch_socket: base.join("launch.sock"),
            search: SearchProvider::BrowserFallback,
            http: reqwest::Client::new(),
        };
        (
            Broker::new(ctx, AuditSink::Memory(Mutex::new(Vec::new()))),
            base,
        )
    }

    fn req(action: &str, args: Value) -> ActionRequest {
        ActionRequest {
            task_id: "t".into(),
            step_id: "s1".into(),
            action: action.into(),
            args,
        }
    }

    #[test]
    fn policy_table() {
        let roots = vec![PathBuf::from("/var/lib/aios/user")];
        let risk = |a: &str, v: Value| classify(a, &v, &roots, Risk::Ask).map(|(r, _)| r);
        // free
        assert_eq!(risk("web.search", json!({"query": "rust"})), Ok(Risk::Free));
        assert_eq!(risk("media.play", json!({"query": "lofi"})), Ok(Risk::Free));
        assert_eq!(
            risk("notes.create", json!({"title": "a", "body": "b"})),
            Ok(Risk::Free)
        );
        assert_eq!(risk("fs.read", json!({"path": "todo.txt"})), Ok(Risk::Free));
        assert_eq!(
            risk("app.launch", json!({"name": "browser"})),
            Ok(Risk::Ask)
        );
        // ask
        assert_eq!(
            risk("app.launch", json!({"name": "terminal"})),
            Ok(Risk::Ask)
        );
        assert_eq!(risk("calendar.add", json!({"when": "now"})), Ok(Risk::Ask));
        // never
        assert_eq!(
            risk("fs.read", json!({"path": "/etc/shadow"})),
            Ok(Risk::Never)
        );
        assert_eq!(
            risk("fs.read", json!({"path": "../../etc/shadow"})),
            Ok(Risk::Never)
        );
        assert_eq!(
            risk("fs.read", json!({"path": "/var/lib/aios/user/../ai.key"})),
            Ok(Risk::Never)
        );
        assert_eq!(
            risk("fs.write", json!({"path": "/etc/x", "data": "y"})),
            Ok(Risk::Never)
        );
        assert_eq!(risk("shell.exec", json!({"cmd": "id"})), Ok(Risk::Never));
        assert_eq!(risk("exec", json!({"cmd": "id"})), Ok(Risk::Never));
        assert_eq!(
            risk("http.get", json!({"url": "http://x"})),
            Ok(Risk::Never)
        );
        assert_eq!(risk("net.connect", json!({"host": "x"})), Ok(Risk::Never));
        // malformed arguments are denied outright
        assert!(risk("app.launch", json!({"name": "sh -c id"})).is_err());
        assert!(risk("web.search", json!({"query": "x", "extra": 1})).is_err());
    }

    #[tokio::test]
    async fn free_action_runs_and_is_audited() {
        let (b, base) = broker("free");
        let Decision::Allowed(p) = b.decide(req(
            "notes.create",
            json!({"title": "Buy milk", "body": "2l"}),
        )) else {
            panic!("not allowed")
        };
        let out = b.execute(p).await.unwrap();
        assert_eq!(out.summary, "Saved note buy-milk.md");
        assert!(base.join("notes/buy-milk.md").exists());
        let lines = b.audit_lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["decision"], "allowed");
        assert_eq!(lines[1]["decision"], "executed");
        for key in [
            "ts", "task_id", "step_id", "action", "args", "decision", "outcome",
        ] {
            assert!(lines[1].get(key).is_some(), "{key}");
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn reads_inside_roots_untrusted_and_denials_are_audited() {
        let (b, base) = broker("read");
        let Decision::Allowed(p) = b.decide(req("fs.read", json!({"path": "todo.txt"}))) else {
            panic!()
        };
        let out = b.execute(p).await.unwrap();
        assert!(out.untrusted);
        assert_eq!(out.content.as_deref(), Some("milk"));

        let secret = base.join("secret.txt").to_string_lossy().into_owned();
        assert!(matches!(
            b.decide(req("fs.read", json!({"path": secret}))),
            Decision::Denied(_)
        ));
        // Symlink escape passes the lexical check but fails at execution.
        std::os::unix::fs::symlink(base.join("secret.txt"), base.join("user/link")).unwrap();
        let Decision::Allowed(p) = b.decide(req("fs.read", json!({"path": "link"}))) else {
            panic!()
        };
        assert!(b.execute(p).await.is_err());
        assert!(matches!(
            b.decide(req("shell.exec", json!({"cmd": "id"}))),
            Decision::Denied(_)
        ));
        let lines = b.audit_lines();
        let denied = lines.iter().filter(|l| l["decision"] == "denied").count();
        assert_eq!(denied, 2);
        assert!(lines.iter().any(|l| l["outcome"]
            .as_str()
            .unwrap_or("")
            .starts_with("error: path leads outside")));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn approvals_need_the_right_task_and_cancel_revokes() {
        let (b, base) = broker("ask");
        let Decision::NeedsApproval(t) = b.decide(req("app.launch", json!({"name": "terminal"})))
        else {
            panic!()
        };
        assert_eq!(t.risk, Risk::Ask);
        let id = t.approval_id.clone();
        assert!(
            !b.respond("other-task", &id, true),
            "wrong task cannot approve"
        );
        assert!(!b.respond("t", "made-up-id", true));
        assert!(b.respond("t", &id, false));
        assert!(b.wait(t).await.is_err());
        assert!(!b.respond("t", &id, true), "an answer is final");

        let Decision::NeedsApproval(t) = b.decide(req("app.launch", json!({"name": "terminal"})))
        else {
            panic!()
        };
        assert_eq!(b.pending_approvals(), 1);
        b.cancel_task("t");
        assert_eq!(b.pending_approvals(), 0);
        assert_eq!(b.wait(t).await.unwrap_err(), "approval was withdrawn");

        // Unknown actions can be approved but have nothing to run.
        let Decision::NeedsApproval(t) = b.decide(req("calendar.add", json!({}))) else {
            panic!()
        };
        let id = t.approval_id.clone();
        assert!(b.respond("t", &id, true));
        assert!(b.wait(t).await.is_err());
        let lines = b.audit_lines();
        assert!(lines.iter().any(|l| l["decision"] == "denied_by_user"));
        assert!(lines.iter().any(|l| l["decision"] == "revoked"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn never_list_ignores_case_and_spaces() {
        let roots = vec![PathBuf::from("/var/lib/aios/user")];
        for name in [
            "Shell.exec",
            " shell.exec",
            "EXEC",
            "Net.Connect",
            "FS.Write",
        ] {
            assert_eq!(
                classify(name, &json!({}), &roots, Risk::Ask).map(|(r, _)| r),
                Ok(Risk::Never),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn audit_log_is_a_hash_chain_and_edits_break_it() {
        let (b, base) = broker("chain");
        for q in ["a", "b", "c"] {
            let _ = b.decide(req("web.search", json!({ "query": q })));
        }
        let _ = b.decide(req("shell.exec", json!({"cmd": "id"})));
        let lines = b.audit_raw();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains(GENESIS));
        assert_eq!(verify_chain(lines.iter().map(String::as_str)), Ok(4));

        // Change one decision: the next line no longer matches.
        let mut edited = lines.clone();
        edited[1] = edited[1].replace("\"allowed\"", "\"denied\"");
        assert_eq!(
            verify_chain(edited.iter().map(String::as_str)).map_err(|e| e.0),
            Err(3)
        );
        // Remove a line: also caught.
        let mut cut = lines.clone();
        cut.remove(1);
        assert!(verify_chain(cut.iter().map(String::as_str)).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn file_log_resumes_the_chain_and_rotates() {
        let base = std::env::temp_dir().join(format!("aios-broker-rot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("user")).unwrap();
        let ctx = || Context {
            notes_dir: base.join("notes"),
            read_roots: vec![base.join("user")],
            launch_socket: base.join("launch.sock"),
            search: SearchProvider::BrowserFallback,
            http: reqwest::Client::new(),
        };
        let path = base.join("audit.log");
        let b = Broker::new(ctx(), AuditSink::File(path.clone()));
        let _ = b.decide(req("web.search", json!({"query": "one"})));
        drop(b);
        // A restarted broker links its first line to the last one on disk.
        let b = Broker::new(ctx(), AuditSink::File(path.clone()));
        let _ = b.decide(req("web.search", json!({"query": "two"})));
        assert_eq!(
            verify_chain(b.audit_raw().iter().map(String::as_str)),
            Ok(2)
        );
        // Past the size limit the log moves to audit.log.1 and the chain
        // continues across the two files.
        let big = "x".repeat(4096);
        while std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) <= AUDIT_ROTATE_BYTES {
            let _ = b.decide(req("web.search", json!({ "query": big })));
        }
        let _ = b.decide(req("web.search", json!({"query": "after"})));
        assert!(rotated_path(&path).exists());
        assert!(std::fs::metadata(&path).unwrap().len() < 10_000);
        let all = b.audit_raw();
        assert_eq!(verify_chain(all.iter().map(String::as_str)), Ok(all.len()));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[tokio::test]
    async fn unanswered_approval_expires_and_late_answer_is_refused() {
        let (b, base) = broker("expire");
        let b = b.with_approval_timeout(Duration::from_millis(50));
        let Decision::NeedsApproval(t) = b.decide(req("app.launch", json!({"name": "terminal"})))
        else {
            panic!()
        };
        let id = t.approval_id.clone();
        let err = b.wait(t).await.unwrap_err();
        assert!(err.starts_with("no answer"), "{err}");
        assert_eq!(b.pending_approvals(), 0);
        assert!(!b.respond("t", &id, true), "a late click runs nothing");
        assert!(b.audit_lines().iter().any(|l| l["decision"] == "expired"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn decision_is_fast() {
        let roots = vec![PathBuf::from("/var/lib/aios/user")];
        let args = json!({"query": "rust"});
        let t0 = std::time::Instant::now();
        for _ in 0..1000 {
            let _ = classify("web.search", &args, &roots, Risk::Ask);
        }
        let per = t0.elapsed() / 1000;
        assert_eq!(
            classify("calendar.add", &args, &roots, Risk::Never).map(|(r, _)| r),
            Ok(Risk::Never)
        );
        assert!(per.as_micros() < 1000, "decision took {per:?}");
    }
}
