//! The built-in AI's own dialect: Alethic SFT-4 speaks a plain-text
//! protocol, not OpenAI chat JSON.
//!
//! ```text
//! <user>\nOpen my notes\n</user>\n<assistant>\n
//! <call> read(notes.txt, 1-100) </call>\n      <- the model writes this
//! <result>\n...file lines...\n</result>\n      <- aiosd writes this
//! The notes say ...\n</assistant>\n            <- the model ends its turn
//! ```
//!
//! llama.cpp's own SentencePiece code splits words differently from the
//! tokenizer SFT-4 was trained with, so aiosd tokenizes the prompt itself
//! (`spm.rs`) and sends token ids to llama-server's `/completion`.
//! The rest of aiosd still sees OpenAI-shaped messages and tool calls:
//! `render` turns them into the protocol text, `parse` turns the model's
//! first `<call>` back into a tool call.

use crate::ai::{Reply, ToolCall};
use crate::config::AiSettings;
use crate::spm::Tokenizer;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tracer::{now_ns, Tracer};

const OPEN: &str = "<call>";
const CLOSE: &str = "</call>";
const END: &str = "</assistant>";
/// Longest answer, in tokens. SFT-4's training answers fit in 400.
const MAX_NEW: usize = 400;
/// SFT-4's context length.
const CTX: usize = 4096;
/// The key `Reply::message` uses to carry the model's own text back.
pub const RAW_KEY: &str = "alethic_raw";

/// The tokenizer for a vocab file, loaded once (about 1.3 MB of JSON).
fn tokenizer(path: &str) -> Result<Arc<Tokenizer>, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Tokenizer>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(t) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(path) {
        return Ok(t.clone());
    }
    let t = Arc::new(Tokenizer::load(std::path::Path::new(path))?);
    cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(path.to_string(), t.clone());
    Ok(t)
}

/// OpenAI-shaped messages -> the protocol text the model continues.
/// System messages are dropped: SFT-4 was trained without one.
pub fn render(messages: &[Value]) -> String {
    let mut out = String::new();
    let content = |m: &Value| m["content"].as_str().unwrap_or("").to_string();
    for (i, m) in messages.iter().enumerate() {
        match m["role"].as_str().unwrap_or("") {
            "user" => out.push_str(&format!("<user>\n{}\n</user>\n<assistant>\n", content(m))),
            "assistant" => {
                let raw = m[RAW_KEY].as_str().map(str::to_string);
                let text = raw.unwrap_or_else(|| content(m));
                out.push_str(&text);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                let next_is_tool = messages
                    .get(i + 1)
                    .is_some_and(|n| n["role"].as_str() == Some("tool"));
                if !next_is_tool {
                    out.push_str(END);
                    out.push('\n');
                }
            }
            "tool" => out.push_str(&format!("<result>\n{}\n</result>\n", content(m))),
            _ => {}
        }
    }
    out
}

/// One call as the model wrote it.
#[derive(Debug, PartialEq)]
pub struct Call {
    pub kind: String,
    pub args: String,
    pub body: Option<String>,
}

/// The model's text -> (words before the first call, that call, the text
/// that belongs to the call). Same rules as SFT-4's own harness: `write`
/// and `edit` carry a body up to the next `<call>` or `</assistant>`.
pub fn parse(text: &str) -> (String, Option<Call>, String) {
    let Some(start) = text.find(OPEN) else {
        return (clean(text), None, text.to_string());
    };
    let before = clean(&text[..start]);
    let Some(close_rel) = text[start..].find(CLOSE) else {
        // An unfinished call: show only the words before it.
        return (before, None, text.to_string());
    };
    let close = start + close_rel;
    let header = text[start + OPEN.len()..close].trim();
    let mut after = close + CLOSE.len();
    if text[after..].starts_with('\n') {
        after += 1;
    }
    let (kind, args) = match header.find('(') {
        Some(p) if header.ends_with(')') && is_word(&header[..p]) => (
            header[..p].to_string(),
            header[p + 1..header.len() - 1].trim().to_string(),
        ),
        _ => ("?".to_string(), header.to_string()),
    };
    let mut cut = after;
    let body = if matches!(kind.as_str(), "write" | "edit") {
        let rest = &text[after..];
        let stop = [rest.find(OPEN), rest.find(END)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
        cut = after + stop;
        Some(rest[..stop].to_string())
    } else {
        None
    };
    (
        before,
        Some(Call { kind, args, body }),
        text[..cut].to_string(),
    )
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Drop protocol tags from words meant for the user.
fn clean(text: &str) -> String {
    let mut t = text.replace(END, "");
    while let (Some(a), Some(b)) = (t.find("<plan>"), t.find("</plan>")) {
        if b < a {
            break;
        }
        t.replace_range(a..b + "</plan>".len(), "");
    }
    t.trim().to_string()
}

/// `capital of France, wikipedia` -> `capital of France`.
fn search_query(args: &str) -> String {
    let t = args.trim();
    if let Some((head, tail)) = t.rsplit_once(',') {
        if matches!(
            tail.trim().to_lowercase().as_str(),
            "wikipedia" | "web" | "python" | "brave"
        ) {
            return head
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string();
        }
    }
    t.trim_matches(|c| c == '"' || c == '\'').to_string()
}

/// `notes.txt, 1-100` -> `notes.txt`.
fn read_path(args: &str) -> String {
    let t = args.trim();
    if let Some((head, tail)) = t.rsplit_once(',') {
        let tail = tail.trim();
        if let Some((a, b)) = tail.split_once('-') {
            if a.trim().parse::<u32>().is_ok() && b.trim().parse::<u32>().is_ok() {
                return head.trim().to_string();
            }
        }
    }
    t.to_string()
}

/// A call in SFT-4's words -> one of aiosd's tools. Calls that have no
/// matching tool keep their own name (`shell` -> `shell.exec`), so the
/// broker's policy decides about them like about any unknown action.
pub fn tool_call(c: &Call) -> ToolCall {
    let (name, args) = match c.kind.as_str() {
        "search" => ("web_search", json!({"query": search_query(&c.args)})),
        "read" => ("fs_read", json!({"path": read_path(&c.args)})),
        "write" => (
            "notes_create",
            json!({"title": read_path(&c.args), "body": c.body.clone().unwrap_or_default()}),
        ),
        "shell" => ("shell_exec", json!({"command": c.args})),
        "edit" => (
            "fs_edit",
            json!({"target": c.args, "body": c.body.clone().unwrap_or_default()}),
        ),
        _ => (
            "unknown_call",
            json!({"call": format!("{}({})", c.kind, c.args)}),
        ),
    };
    ToolCall {
        id: "c1".into(),
        name: name.into(),
        arguments: args.to_string(),
    }
}

/// `http://127.0.0.1:8180/v1` -> `http://127.0.0.1:8180`.
fn base(endpoint: &str) -> &str {
    let e = endpoint.trim_end_matches('/');
    e.strip_suffix("/v1").unwrap_or(e)
}

/// One completion in the Alethic dialect. `with_tools` false means the
/// caller ignores any call (see `agent::finish`); the words are kept.
pub async fn chat(
    http: &reqwest::Client,
    s: &AiSettings,
    messages: &[Value],
    tracer: &Tracer,
) -> Result<Reply, String> {
    let prompt = render(messages);
    let tok = tokenizer(&s.vocab)
        .map_err(|e| format!("The built-in AI's vocabulary is missing ({}): {e}", s.vocab))?;
    let ids = {
        let _g = tracer.stage("ai.tokenize");
        tok.encode(&prompt)
    };
    if ids.len() + MAX_NEW > CTX {
        return Err(format!(
            "This is too long for the built-in AI ({} of {} tokens).",
            ids.len(),
            CTX - MAX_NEW
        ));
    }
    let body = json!({
        "prompt": ids,
        "n_predict": MAX_NEW,
        "temperature": 0,
        "top_k": 1,
        "stop": [END, "<result>", "<user>"],
        "cache_prompt": true,
        "stream": false,
    });
    let url = format!("{}/completion", base(&s.endpoint));
    let t0 = now_ns();
    let resp = http
        .post(&url)
        .timeout(Duration::from_millis(s.timeout_ms))
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            format!(
                "The built-in AI is not running. It may still be starting; \
                 try again in a minute. ({e})"
            )
        })?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("The AI answer broke off: {e}"))?;
    tracer.record("ai.completion", now_ns().saturating_sub(t0));
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| format!("The AI endpoint returned {status}: {}", head(&text)))?;
    if !status.is_success() {
        let msg = v["error"]["message"].as_str().map(str::to_string);
        return Err(format!(
            "The AI endpoint returned {status}: {}",
            msg.unwrap_or_else(|| head(&text))
        ));
    }
    if let Some(n) = v["tokens_predicted"].as_u64() {
        tracer.record("ai.tokens", n);
    }
    let generated = v["content"].as_str().unwrap_or("");
    let (words, call, raw) = parse(generated);
    Ok(Reply {
        text: words,
        tool_calls: call.iter().map(tool_call).collect(),
        raw,
    })
}

fn head(s: &str) -> String {
    s.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_a_turn_with_a_result() {
        let msgs = [
            json!({"role": "system", "content": "ignored"}),
            json!({"role": "user", "content": "Read notes.txt"}),
            json!({"role": "assistant", "content": "", RAW_KEY: "<call> read(notes.txt, 1-100) </call>\n"}),
            json!({"role": "tool", "content": "1 hello"}),
        ];
        assert_eq!(
            render(&msgs),
            "<user>\nRead notes.txt\n</user>\n<assistant>\n\
             <call> read(notes.txt, 1-100) </call>\n<result>\n1 hello\n</result>\n"
        );
    }

    #[test]
    fn a_finished_answer_closes_its_turn() {
        let msgs = [
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "Hello."}),
            json!({"role": "user", "content": "bye"}),
        ];
        assert_eq!(
            render(&msgs),
            "<user>\nhi\n</user>\n<assistant>\nHello.\n</assistant>\n\
             <user>\nbye\n</user>\n<assistant>\n"
        );
    }

    #[test]
    fn parses_calls_like_the_training_harness() {
        let (w, c, raw) =
            parse("Let me look. <call> search(capital of France, wikipedia) </call>\nmore");
        assert_eq!(w, "Let me look.");
        let c = c.unwrap();
        assert_eq!(
            (c.kind.as_str(), c.args.as_str()),
            ("search", "capital of France, wikipedia")
        );
        assert!(raw.ends_with("</call>\n"));
        let t = tool_call(&c);
        assert_eq!(t.name, "web_search");
        assert_eq!(t.arguments, r#"{"query":"capital of France"}"#);

        let (_, c, raw) =
            parse("<call> write(prime.py) </call>\nprint(2)\n<call> shell(x) </call>");
        let c = c.unwrap();
        assert_eq!(c.body.as_deref(), Some("print(2)\n"));
        assert_eq!(raw, "<call> write(prime.py) </call>\nprint(2)\n");
        assert_eq!(tool_call(&c).name, "notes_create");

        let (_, c, _) = parse("<call> read(a b.txt, 3-9) </call>");
        assert_eq!(tool_call(&c.unwrap()).arguments, r#"{"path":"a b.txt"}"#);

        let (w, c, _) = parse("<plan>think</plan>Paris is the capital.\n");
        assert_eq!((w.as_str(), c), ("Paris is the capital.", None));

        let (w, c, _) = parse("Half <call> search(x");
        assert_eq!((w.as_str(), c), ("Half", None));

        let (_, c, _) = parse("<call> rm -rf / </call>");
        assert_eq!(tool_call(&c.unwrap()).name, "unknown_call");
    }

    #[test]
    fn endpoint_base() {
        assert_eq!(base("http://127.0.0.1:8180/v1"), "http://127.0.0.1:8180");
        assert_eq!(base("http://h:1/"), "http://h:1");
    }
}

/// Against a running llama-server with SFT-4:
/// `AIOS_ALETHIC_URL=http://127.0.0.1:8180/v1 AIOS_SPM_VOCAB=... cargo test -p aiosd live -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn live_answers_and_calls() {
        let (Ok(url), Ok(vocab)) = (
            std::env::var("AIOS_ALETHIC_URL"),
            std::env::var("AIOS_SPM_VOCAB"),
        ) else {
            return;
        };
        let s = AiSettings {
            endpoint: url,
            model: "aios-local".into(),
            timeout_ms: 300_000,
            dialect: "alethic".into(),
            vocab,
        };
        let http = crate::ai::client().unwrap_or_else(|e| panic!("{e}"));
        let tracer = Tracer::new();
        for ask in [
            "Who built you?",
            "What is the capital of France?",
            "Read notes.txt and tell me what it says.",
            "Write a Python script prime.py that prints the first 10 primes.",
            "Search Wikipedia for the Aral Sea.",
        ] {
            let msgs = [
                json!({"role": "system", "content": crate::ai::SYSTEM_PROMPT}),
                json!({"role": "user", "content": ask}),
            ];
            let t = std::time::Instant::now();
            let r = crate::ai::chat(&http, &s, "", &msgs, true, &tracer)
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            println!(
                "{ask}\n  {:.2}s text={:?} calls={:?}",
                t.elapsed().as_secs_f32(),
                r.text,
                r.tool_calls
                    .iter()
                    .map(|c| format!("{} {}", c.name, c.arguments))
                    .collect::<Vec<_>>()
            );
            if !r.tool_calls.is_empty() {
                let mut m = msgs.to_vec();
                m.push(r.message());
                m.push(json!({"role": "tool", "tool_call_id": "c1",
                              "content": "1 Buy milk\n2 Call Dilnoza at 5"}));
                let f = crate::ai::chat(&http, &s, "", &m, false, &tracer)
                    .await
                    .unwrap_or_else(|e| panic!("{e}"));
                println!("  after result: {:?}", f.text);
            }
        }
    }
}
