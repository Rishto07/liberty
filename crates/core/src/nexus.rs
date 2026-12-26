//! Stateless agent protocol. This fixture never executes tools, reads files or uses the network.
use crate::{CoreError, MAX_INPUT_BYTES, MAX_MESSAGES, MAX_MOCK_OUTPUT_UNITS, MAX_OUTPUT_BYTES};
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub const MODEL: &str = "liberty/nexus-fixture-v1";
pub const READ: &str = "liberty_fixture_read";
pub const TEST: &str = "liberty_fixture_test";
pub const MAX_TOOLS: usize = 32;
pub const MAX_ARGUMENT_BYTES: usize = 8192;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub name: String,
    pub arguments: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: Function,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Text { role: crate::Role, text: String },
    Call(Call),
    Result { id: String, output: String },
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub parameters: Value,
    #[serde(default)]
    pub strict: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Auto,
    None,
    Required,
    Named(String),
}
#[derive(Clone, Debug)]
pub struct Request {
    pub id: String,
    pub items: Vec<Item>,
    pub tools: Vec<Tool>,
    pub choice: Choice,
    pub output_units: u32,
}
fn identifier(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}
pub fn fixture_schema(name: &str) -> Option<Value> {
    match name {
        READ => Some(
            json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}),
        ),
        TEST => Some(
            json!({"type":"object","properties":{"suite":{"type":"string"}},"required":["suite"],"additionalProperties":false}),
        ),
        _ => None,
    }
}
fn arguments(name: &str) -> Option<&'static str> {
    match name {
        READ => Some(r#"{"path":"src/math.js"}"#),
        TEST => Some(r#"{"suite":"math"}"#),
        _ => None,
    }
}
fn validate_call(call: &Call) -> Result<(), CoreError> {
    if call.kind != "function"
        || !identifier(&call.id, 128)
        || !identifier(&call.function.name, 64)
        || call.function.arguments.len() > MAX_ARGUMENT_BYTES
    {
        return Err(CoreError::Invalid("invalid function call"));
    }
    let args: Value = serde_json::from_str(&call.function.arguments)
        .map_err(|_| CoreError::Invalid("function arguments must be valid JSON"))?;
    if !args.is_object() {
        return Err(CoreError::Invalid(
            "function arguments must be a JSON object",
        ));
    }
    Ok(())
}
impl Request {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.items.is_empty() || self.items.len() > MAX_MESSAGES {
            return Err(CoreError::Invalid("agent input must contain 1-128 items"));
        }
        if self.tools.len() > MAX_TOOLS {
            return Err(CoreError::Invalid("at most 32 declared tools"));
        }
        if !(1..=MAX_MOCK_OUTPUT_UNITS).contains(&self.output_units) {
            return Err(CoreError::Invalid(
                "fixture output budget must be 1-4096 units",
            ));
        }
        let mut names = HashSet::new();
        let mut bytes = 0usize;
        for tool in &self.tools {
            if !identifier(&tool.name, 64)
                || !names.insert(tool.name.as_str())
                || tool.parameters.get("type").and_then(Value::as_str) != Some("object")
            {
                return Err(CoreError::Invalid(
                    "tools require unique names and object parameter schemas",
                ));
            }
            bytes = bytes.saturating_add(
                serde_json::to_vec(tool)
                    .map_err(|_| CoreError::Invalid("invalid tool"))?
                    .len(),
            );
            if let Some(schema) = fixture_schema(&tool.name)
                && tool.parameters != schema
            {
                return Err(CoreError::Invalid(
                    "fixture function schema must match its published contract",
                ));
            }
        }
        let supported = |name: &str| names.contains(name) && fixture_schema(name).is_some();
        match &self.choice {
            Choice::Named(s) if !supported(s) => {
                return Err(CoreError::Invalid(
                    "named fixture function not declared or supported",
                ));
            }
            Choice::Required if !names.iter().any(|n| supported(n)) => {
                return Err(CoreError::Invalid(
                    "required choice needs a supported fixture function",
                ));
            }
            _ => {}
        }
        let mut seen = HashSet::new();
        let mut pending = HashMap::new();
        let mut user = false;
        for item in &self.items {
            match item {
                Item::Text { role, text } => {
                    if !pending.is_empty() {
                        return Err(CoreError::Invalid(
                            "tool results must resolve pending calls before another message",
                        ));
                    }
                    bytes = bytes.saturating_add(text.len());
                    user |= *role == crate::Role::User && !text.trim().is_empty();
                }
                Item::Call(call) => {
                    validate_call(call)?;
                    if !user || !seen.insert(call.id.as_str()) {
                        return Err(CoreError::Invalid(
                            "call IDs must be unique and follow user input",
                        ));
                    }
                    bytes = bytes.saturating_add(
                        call.function.arguments.len() + call.function.name.len() + call.id.len(),
                    );
                    pending.insert(call.id.as_str(), call.function.name.as_str());
                }
                Item::Result { id, output } => {
                    if pending.remove(id.as_str()).is_none() || output.trim().is_empty() {
                        return Err(CoreError::Invalid(
                            "tool result missing matching unresolved call or content",
                        ));
                    }
                    bytes = bytes.saturating_add(output.len() + id.len());
                }
            }
        }
        if !user || !pending.is_empty() || bytes > MAX_INPUT_BYTES {
            return Err(CoreError::Invalid(
                "agent input has no user message, unresolved calls or exceeds 64 KiB",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Stop,
    Length,
    ToolCalls,
}
impl Finish {
    pub fn chat(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ToolCalls => "tool_calls",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Text(String),
    Call(Call),
    Finished(Finish),
}
pub type AgentStream = Pin<Box<dyn Stream<Item = Result<Event, CoreError>> + Send>>;
pub trait Adapter: Send + Sync {
    fn start(&self, request: Request, cancellation: CancellationToken) -> AgentStream;
}
pub struct Fixture {
    pub delay: Duration,
}
impl Default for Fixture {
    fn default() -> Self {
        Self {
            delay: Duration::from_millis(12),
        }
    }
}
impl Adapter for Fixture {
    fn start(&self, request: Request, cancellation: CancellationToken) -> AgentStream {
        let delay = self.delay;
        Box::pin(async_stream::stream! {
            if let Err(err) = request.validate() { yield Err(err); return; }
            let last_user = request.items.iter().rposition(|i| matches!(i, Item::Text { role: crate::Role::User, .. })).unwrap_or(0);
            let past: HashSet<_> = request.items[last_user..].iter().filter_map(|i| if let Item::Call(c) = i { Some(c.function.name.as_str()) } else { None }).collect();
            let offered = |name: &str| request.tools.iter().any(|t| t.name == name);
            let selected = match &request.choice {
                Choice::None => None,
                Choice::Named(name) => Some(name.as_str()),
                Choice::Auto => [READ, TEST].into_iter().find(|n| offered(n) && !past.contains(n)),
                Choice::Required => [READ, TEST].into_iter().find(|n| offered(n) && !past.contains(n))
                    .or_else(|| [READ, TEST].into_iter().find(|n| offered(n))),
            };
            if let Some(name) = selected {
                let args = arguments(name).expect("only fixture functions selected").to_string();
                if args.chars().count() > request.output_units as usize {
                    yield Ok(Event::Finished(Finish::Length)); return;
                }
                tokio::select! { biased; _ = cancellation.cancelled() => { yield Err(CoreError::Cancelled); return; }, _ = tokio::time::sleep(delay) => {} }
                yield Ok(Event::Call(Call { id: format!("call_{}", request.id), kind: "function".into(), function: Function { name: name.into(), arguments: args } }));
                if cancellation.is_cancelled() { yield Err(CoreError::Cancelled); return; }
                yield Ok(Event::Finished(Finish::ToolCalls));
                return;
            }
            let text = if !past.is_empty() {
                "[LIBERTY NEXUS fixture] Completed the deterministic tool transcript; results are client-supplied, not independently verified.".to_string()
            } else {
                "[LIBERTY NEXUS fixture] Ready for a deterministic coding-agent protocol test.".to_string()
            };
            let cap = request.output_units as usize;
            let chars: Vec<_> = text.chars().take(cap).collect();
            for chunk in chars.chunks(12) {
                tokio::select! { biased; _ = cancellation.cancelled() => { yield Err(CoreError::Cancelled); return; }, _ = tokio::time::sleep(delay) => {} }
                yield Ok(Event::Text(chunk.iter().collect()));
            }
            if cancellation.is_cancelled() { yield Err(CoreError::Cancelled); return; }
            yield Ok(Event::Finished(if text.chars().count() > cap { Finish::Length } else { Finish::Stop }));
        })
    }
}

/// Authenticated callers own tool execution. Validate the entire call before any wire emission.
pub struct Contract<'a> {
    request: &'a Request,
    pub text: String,
    pub call: Option<Call>,
    finish: Option<Finish>,
}
impl<'a> Contract<'a> {
    pub fn new(request: &'a Request) -> Self {
        Self {
            request,
            text: String::new(),
            call: None,
            finish: None,
        }
    }
    pub fn accept(&mut self, event: &Event) -> Result<(), CoreError> {
        let invalid =
            || CoreError::Protocol("invalid agent event, tool selection, arguments or terminal");
        if self.finish.is_some() {
            return Err(invalid());
        }
        match event {
            Event::Text(t) => {
                if t.is_empty()
                    || self.call.is_some()
                    || self.text.len().saturating_add(t.len()) > MAX_OUTPUT_BYTES
                    || self.text.chars().count().saturating_add(t.chars().count())
                        > self.request.output_units as usize
                    || matches!(&self.request.choice, Choice::Required | Choice::Named(_))
                {
                    return Err(invalid());
                }
                self.text.push_str(t);
            }
            Event::Call(c) => {
                let allowed = self.request.tools.iter().any(|t| {
                    t.name == c.function.name
                        && fixture_schema(&t.name).as_ref() == Some(&t.parameters)
                });
                let exact = arguments(&c.function.name).is_some_and(|a| c.function.arguments == a);
                if validate_call(c).is_err()
                    || !allowed
                    || !exact
                    || self.call.is_some()
                    || !self.text.is_empty()
                    || matches!(&self.request.choice, Choice::None)
                    || matches!(&self.request.choice, Choice::Named(n) if n != &c.function.name)
                    || c.function.arguments.chars().count() > self.request.output_units as usize
                    || self
                        .request
                        .items
                        .iter()
                        .any(|i| matches!(i, Item::Call(old) if old.id == c.id))
                {
                    return Err(invalid());
                }
                self.call = Some(c.clone());
            }
            Event::Finished(f) => {
                if (*f == Finish::ToolCalls) != self.call.is_some()
                    || (*f == Finish::Stop
                        && (self.text.is_empty()
                            || matches!(&self.request.choice, Choice::Required | Choice::Named(_))))
                {
                    return Err(invalid());
                }
                self.finish = Some(*f);
            }
        }
        Ok(())
    }
    pub fn finish(&self) -> Result<Finish, CoreError> {
        self.finish
            .ok_or(CoreError::Protocol("agent stream missing terminal"))
    }
}
