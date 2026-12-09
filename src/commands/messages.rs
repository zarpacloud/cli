//! `zarpa messages`: the project's messages (email, SMS, WhatsApp) from the
//! terminal.
//!
//! - `list [--channel …] [--status failed]`: newest first, one line each.
//! - `resend <id> [--only failed|all]`: a new message linked to the original;
//!   prints its id and the recipients left out because they are suppressed.
//! - `retry [--ids a,b] [--channel …] [--since …] [--until …]`: failed
//!   messages again, one line per result; exits 1 if any was not retried.
//!   Asks first on a terminal; `--yes` elsewhere.
//! - `why <address>`: why an address or number gets no messages, and what
//!   lifting it means.
//! - `test <providerId> --to <number>`: a real message through an SMS or
//!   WhatsApp provider, to check it end to end.
//!
//! Message bodies are never printed. Addresses and numbers are shortened
//! (`a***@example.com`, `+593*****4567`) except with `--json`, which prints
//! the engine's answer without bodies.
use super::keyed::{self, KeyedTarget, check_id, confirmed, mask};
use super::{CliEnv, Failure, finish, runtime, usage};
use crate::console::seg;
use crate::exit;
use crate::project::{Method, ProjectApi};
use crate::term;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

/// Messages the engine takes per retry request.
pub const RETRY_MAX: usize = 100;
/// Messages per list page.
const PAGE: usize = 100;
/// Pages a list reads at most, so a misbehaving server cannot loop us.
const MAX_PAGES: usize = 200;
pub const CHANNELS: [&str; 3] = ["email", "sms", "whatsapp"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessagesAction {
    List { channel: Option<String>, status: Option<String>, limit: usize },
    Resend { id: String, only: Option<String> },
    Retry { ids: Vec<String>, channel: Option<String>, since: Option<String>, until: Option<String> },
    Why { address: String, channel: Option<String> },
    Test { provider: String, to: String },
}

#[derive(Debug, Clone)]
pub struct MessagesArgs {
    pub action: MessagesAction,
    pub target: KeyedTarget,
    pub json: bool,
    /// `retry --yes`.
    pub yes: bool,
    /// Someone can answer a question on the terminal.
    pub interactive: bool,
}

pub fn run(
    args: &MessagesArgs,
    env: CliEnv,
    var: &dyn Fn(&str) -> Option<String>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let result = messages(args, env, var, input, out, err);
    finish("messages", result, err)
}

/// `+` and 8–15 digits, the first not 0, after dropping spaces, dots,
/// dashes and parentheses (the engine's rule).
pub fn e164(raw: &str) -> Option<String> {
    let s: String = raw.chars().filter(|c| !matches!(c, ' ' | '.' | '-' | '(' | ')')).collect();
    let digits = s.strip_prefix('+')?;
    let ok = (8..=15).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit()) && !digits.starts_with('0');
    ok.then_some(s)
}

fn check_channel(c: &Option<String>) -> Result<(), Failure> {
    match c {
        Some(c) if !CHANNELS.contains(&c.as_str()) => {
            Err(usage(format!("--channel must be email, sms or whatsapp (not {:?})", term::line(c))))
        }
        _ => Ok(()),
    }
}

fn check_flags(a: &MessagesAction) -> Result<(), Failure> {
    match a {
        MessagesAction::List { channel, .. } | MessagesAction::Why { channel, .. } => check_channel(channel),
        MessagesAction::Resend { id, only } => {
            check_id("message", id)?;
            match only.as_deref() {
                None | Some("all" | "failed") => Ok(()),
                Some(o) => Err(usage(format!("--only must be all or failed (not {:?})", term::line(o)))),
            }
        }
        MessagesAction::Retry { ids, channel, since, until } => {
            for id in ids {
                check_id("message", id)?;
            }
            check_channel(channel)?;
            if ids.is_empty() && channel.is_none() && since.is_none() && until.is_none() {
                return Err(usage(
                    "say which failed messages to retry: --ids a,b or a filter (--channel, --since, --until)",
                ));
            }
            if !ids.is_empty() && (channel.is_some() || since.is_some() || until.is_some()) {
                return Err(usage("--ids and a filter (--channel, --since, --until) do not go together"));
            }
            Ok(())
        }
        MessagesAction::Test { provider, to } => {
            check_id("provider", provider)?;
            if e164(to).is_none() {
                return Err(usage(format!(
                    "--to {:?} is not a number in international format (for example +593991234567)",
                    term::line(to)
                )));
            }
            Ok(())
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The message as the engine sent it, without anything that holds a body.
pub fn without_body(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        for k in ["content", "text", "html", "body"] {
            o.remove(k);
        }
        if let Some(d) = o.get_mut("data").and_then(Value::as_object_mut) {
            for k in ["content", "text", "html", "body", "params", "subject"] {
                d.remove(k);
            }
            if let Some(t) = d.get_mut("template").and_then(Value::as_object_mut) {
                t.remove("params");
            }
        }
    }
    v
}

fn print_json(out: &mut dyn Write, v: &Value) -> Result<i32, Failure> {
    writeln!(out, "{v}").map_err(runtime)?;
    Ok(exit::OK)
}

/// Why a retry left a message out, in words.
pub fn skip_reason(reason: &str) -> &'static str {
    match reason {
        "not_failed" => "it did not fail",
        "body_gone" => "its content is no longer kept, so it cannot be sent again",
        "retry_open" => "a retry of it is already on its way",
        "cap" => "today's sending limit for the channel is reached",
        "paused" => "sending is paused for the channel",
        "no_provider" => "no active provider for the channel",
        _ => "the engine did not retry it",
    }
}

/// What a suppression means and what lifting it does.
fn suppression_text(reason: &str) -> &'static str {
    match reason {
        "bounce" => {
            "messages to it bounced. Lift it only if the address was fixed: another bounce suppresses it again and hurts your sender reputation"
        }
        "complaint" => {
            "its owner marked a message as spam. Lift it only if they asked you to: another complaint can pause your sending"
        }
        "stop" => "its owner replied STOP. Only they can lift it, by replying START",
        "invalid" => "the provider says the number cannot receive messages. Lift it only after the number is corrected",
        "manual" => "it was added by hand. Lifting it lets messages go again",
        _ => "lifting it lets messages go again",
    }
}

fn messages(
    args: &MessagesArgs,
    env: CliEnv,
    var: &dyn Fn(&str) -> Option<String>,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Failure> {
    // Everything that needs no engine is checked before any request.
    check_flags(&args.action)?;
    if let MessagesAction::Retry { ids, .. } = &args.action {
        let what = if ids.is_empty() {
            "the failed messages that match".to_string()
        } else {
            format!("{} failed messages", ids.len())
        };
        let go = confirmed(
            args.yes,
            args.interactive,
            &format!("Send {what} again? Each counts toward today's sending limit."),
            "retrying sends messages again and counts toward today's limit: pass --yes to confirm",
            input,
            err,
        )?;
        if !go {
            writeln!(out, "nothing sent").map_err(runtime)?;
            return Ok(exit::OK);
        }
    }
    let (api, _console) = keyed::project_api(&args.target, &env, var)?;
    let io = |e: std::io::Error| runtime(e);
    match &args.action {
        MessagesAction::List { channel, status, limit } => list(&api, args.json, channel, status, *limit, out),
        MessagesAction::Resend { id, only } => {
            let mut body = json!({});
            if let Some(o) = only {
                body["only"] = json!(o);
            }
            let path = format!("/zarpa/messaging/messages/{}/resend", seg(id).map_err(|e| usage(e.message))?);
            let r = api
                .call(Method::POST, &path, &body)
                .map_err(|e| keyed::engine(&format!("resending message {id}"), &e, Some("messages.write")))?;
            if args.json {
                return print_json(out, &without_body(&r));
            }
            writeln!(
                out,
                "message {} resent as {} ({})",
                term::line(id),
                term::line(s(&r, "$id")),
                term::line(s(&r, "status"))
            )
            .map_err(io)?;
            for k in r.get("skipped").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
                let since = s(k, "since");
                let since = if since.is_empty() { String::new() } else { format!(" since {}", term::line(since)) };
                writeln!(
                    out,
                    "  skipped {}: {}{since} (zarpa messages why <address>)",
                    mask(s(k, "address")),
                    term::line(s(k, "reason"))
                )
                .map_err(io)?;
            }
            Ok(exit::OK)
        }
        MessagesAction::Retry { ids, channel, since, until } => retry(&api, args.json, ids, channel, since, until, out),
        MessagesAction::Why { address, channel } => {
            let path = format!("/zarpa/messaging/suppressions/{}", seg(address).map_err(|e| usage(e.message))?);
            let query: Vec<(&str, String)> = channel.iter().map(|c| ("channel", c.clone())).collect();
            let v = api
                .get_query(&path, &query)
                .map_err(|e| keyed::engine("explaining the address", &e, Some("providers.read")))?;
            if args.json {
                return print_json(out, &v);
            }
            let shown = mask(address);
            if v.get("suppressed").and_then(Value::as_bool) != Some(true) {
                writeln!(out, "{shown} is not suppressed: messages to it are sent").map_err(io)?;
                return Ok(exit::OK);
            }
            let reason = s(&v, "reason");
            let mut line = format!("{shown} is suppressed ({})", term::line(reason));
            if !s(&v, "since").is_empty() {
                line.push_str(&format!(" since {}", term::line(s(&v, "since"))));
            }
            if !s(&v, "messageId").is_empty() {
                line.push_str(&format!(", after message {}", term::line(s(&v, "messageId"))));
            }
            writeln!(out, "{line}").map_err(io)?;
            writeln!(out, "  {}", suppression_text(reason)).map_err(io)?;
            Ok(exit::OK)
        }
        MessagesAction::Test { provider, to } => {
            let to = e164(to).unwrap_or_default();
            let path = format!("/zarpa/messaging/providers/{}/test-send", seg(provider).map_err(|e| usage(e.message))?);
            let r = api
                .call(Method::POST, &path, &json!({"to": to}))
                .map_err(|e| keyed::engine(&format!("testing provider {provider}"), &e, Some("providers.write")))?;
            if args.json {
                print_json(out, &r)?;
            } else if r.get("ok").and_then(Value::as_bool) == Some(true) {
                let segments = r.get("segments").and_then(Value::as_u64).unwrap_or(1);
                writeln!(
                    out,
                    "the provider accepted the message to {} (reference {}, {segments} segment{})",
                    mask(&to),
                    term::line(s(&r, "providerRef")),
                    if segments == 1 { "" } else { "s" }
                )
                .map_err(io)?;
            } else {
                writeln!(out, "the provider refused the message to {}: {}", mask(&to), term::line(s(&r, "message")))
                    .map_err(io)?;
            }
            Ok(if r.get("ok").and_then(Value::as_bool) == Some(true) { exit::OK } else { exit::RUNTIME })
        }
    }
}

fn list(
    api: &ProjectApi,
    json_out: bool,
    channel: &Option<String>,
    status: &Option<String>,
    limit: usize,
    out: &mut dyn Write,
) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    // The engine lists newest first with limit and offset only; filters apply here.
    let mut found: Vec<Value> = Vec::new();
    let mut offset = 0usize;
    for _ in 0..MAX_PAGES {
        let query = [
            ("queries[]", json!({"method": "limit", "values": [PAGE]}).to_string()),
            ("queries[]", json!({"method": "offset", "values": [offset]}).to_string()),
        ];
        let v = api
            .get_query("/messaging/messages", &query)
            .map_err(|e| keyed::engine("listing messages", &e, Some("messages.read")))?;
        let page = v.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let n = page.len();
        for m in page {
            let ch = match s(&m, "channel") {
                "" => s(&m, "providerType"),
                c => c,
            };
            if channel.as_deref().is_some_and(|c| c != ch) || status.as_deref().is_some_and(|st| st != s(&m, "status"))
            {
                continue;
            }
            found.push(m);
            if found.len() >= limit {
                break;
            }
        }
        let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
        offset += n;
        if n == 0 || found.len() >= limit || offset >= total {
            break;
        }
    }
    if json_out {
        let items: Vec<Value> = found.iter().map(without_body).collect();
        return print_json(out, &json!({"total": items.len(), "messages": items}));
    }
    if found.is_empty() {
        writeln!(out, "no messages match").map_err(io)?;
    }
    for m in &found {
        let ch = match s(m, "channel") {
            "" => s(m, "providerType"),
            c => c,
        };
        let recipients = m.get("recipients").and_then(Value::as_array);
        let mut line = format!(
            "{}  {ch}  {}  {}",
            term::line(s(m, "$id")),
            term::line(s(m, "status")),
            term::line(s(m, "$createdAt"))
        );
        if let Some(rs) = recipients {
            let failed = rs.iter().filter(|r| matches!(s(r, "state"), "failed" | "bounced" | "suppressed")).count();
            line.push_str(&format!("  {} recipients", rs.len()));
            if failed > 0 {
                line.push_str(&format!(", {failed} not reached"));
            }
        }
        if !s(m, "resendOf").is_empty() {
            line.push_str(&format!("  (resend of {})", term::line(s(m, "resendOf"))));
        }
        writeln!(out, "{line}").map_err(io)?;
    }
    Ok(exit::OK)
}

fn retry(
    api: &ProjectApi,
    json_out: bool,
    ids: &[String],
    channel: &Option<String>,
    since: &Option<String>,
    until: &Option<String>,
    out: &mut dyn Write,
) -> Result<i32, Failure> {
    let io = |e: std::io::Error| runtime(e);
    let mut results: Vec<Value> = Vec::new();
    let mut more = false;
    let call = |body: &Value| {
        api.call(Method::POST, "/zarpa/messaging/messages/retry", body)
            .map_err(|e| keyed::engine("retrying messages", &e, Some("messages.write")))
    };
    if ids.is_empty() {
        let mut filter = json!({});
        for (k, v) in [("channel", channel), ("since", since), ("until", until)] {
            if let Some(v) = v {
                filter[k] = json!(v);
            }
        }
        let r = call(&json!({"filter": filter}))?;
        results.extend(r.get("results").and_then(Value::as_array).cloned().unwrap_or_default());
        more = r.get("more").and_then(Value::as_bool) == Some(true);
    } else {
        for (n, chunk) in ids.chunks(RETRY_MAX).enumerate() {
            let r = call(&json!({"ids": chunk})).map_err(|Failure(code, m)| {
                let done = n * RETRY_MAX;
                Failure(code, if done == 0 { m } else { format!("{m}\n(the first {done} were already handled)") })
            })?;
            let got = r.get("results").and_then(Value::as_array).cloned().unwrap_or_default();
            // One result per id, in the order given; an id without an answer is reported.
            for id in chunk {
                results.push(got.iter().find(|x| s(x, "messageId") == id).cloned().unwrap_or_else(
                    || json!({"messageId": id, "result": "skipped", "newMessageId": null, "reason": "no_answer"}),
                ));
            }
        }
    }
    let skipped = results.iter().filter(|r| s(r, "result") != "retried").count();
    if json_out {
        let retried = results.len() - skipped;
        print_json(out, &json!({"total": results.len(), "retried": retried, "results": results, "more": more}))?;
    } else {
        if results.is_empty() {
            writeln!(out, "no failed messages match").map_err(io)?;
        }
        for r in &results {
            if s(r, "result") == "retried" {
                writeln!(out, "{} retried as {}", term::line(s(r, "messageId")), term::line(s(r, "newMessageId")))
                    .map_err(io)?;
            } else {
                writeln!(out, "{} not retried: {}", term::line(s(r, "messageId")), skip_reason(s(r, "reason")))
                    .map_err(io)?;
            }
        }
        if more {
            writeln!(
                out,
                "more failed messages match than one retry takes ({RETRY_MAX}); run it again for the next ones"
            )
            .map_err(io)?;
        }
    }
    Ok(if skipped > 0 { exit::RUNTIME } else { exit::OK })
}
