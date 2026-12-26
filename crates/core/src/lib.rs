//! Provider-neutral contracts. No network access, shell execution, or account credentials.
pub mod nexus;
pub mod router;
pub mod sdk;
pub mod session;
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use std::{pin::Pin, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub const MOCK_MODEL: &str = "liberty/mock-v1";
pub const MAX_MESSAGES: usize = 128;
pub const MAX_INPUT_BYTES: usize = 65_536;
pub const MAX_OUTPUT_BYTES: usize = 65_536;
pub const MAX_MOCK_OUTPUT_UNITS: u32 = 4096;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnRequest {
    pub request_id: String,
    pub model: String,
    pub messages: Vec<Message>,
    /// Deterministic fixture capacity, measured in Unicode scalar values, not LLM tokens.
    pub output_units: u32,
}

impl TurnRequest {
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.messages.is_empty() || self.messages.len() > MAX_MESSAGES {
            return Err(CoreError::Invalid("messages must contain 1–128 entries"));
        }
        let bytes = self
            .messages
            .iter()
            .try_fold(0usize, |n, m| n.checked_add(m.text.len()));
        if bytes.is_none_or(|n| n > MAX_INPUT_BYTES) {
            return Err(CoreError::Invalid(
                "message content exceeds the 64 KiB input limit",
            ));
        }
        if !self
            .messages
            .iter()
            .any(|m| m.role == Role::User && !m.text.trim().is_empty())
        {
            return Err(CoreError::Invalid("a non-empty user message is required"));
        }
        if self.output_units == 0 || self.output_units > MAX_MOCK_OUTPUT_UNITS {
            return Err(CoreError::Invalid(
                "mock output budget must be 1–4096 units",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    DeterministicFixture,
    UnapprovedWeb,
    ManualHandoff,
    LocalRuntime,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub model: String,
    pub provider: String,
    pub access: AccessMode,
    pub enabled: bool,
    pub reason: &'static str,
    pub text: bool,
    pub streaming: bool,
    pub native_tools: bool,
    pub official_token_usage: bool,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
}

impl FinishReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderEvent {
    TextDelta(String),
    Finished(FinishReason),
}

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum CoreError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("provider is not authorized or enabled")]
    ProviderDisabled,
    #[error("unknown model")]
    UnknownModel,
    #[error("provider stream protocol violation: {0}")]
    Protocol(&'static str),
    #[error("turn cancelled")]
    Cancelled,
    #[error("turn deadline exceeded")]
    Deadline,
    #[error("local provider unavailable")]
    Unavailable,
    #[error("operator declined the handoff")]
    Declined,
}

pub type ProviderStream = Pin<Box<dyn Stream<Item = Result<ProviderEvent, CoreError>> + Send>>;

pub trait ProviderAdapter: Send + Sync {
    fn descriptor(&self) -> ProviderDescriptor;
    fn start(&self, request: TurnRequest, cancellation: CancellationToken) -> ProviderStream;
}

/// The default permissive access is strictly a local fixture, never third-party inference.
pub struct ProviderRegistry {
    mock: Arc<dyn ProviderAdapter>,
    descriptors: Vec<ProviderDescriptor>,
}

impl ProviderRegistry {
    pub fn new(mock: Arc<dyn ProviderAdapter>) -> Self {
        let mut descriptors = vec![mock.descriptor()];
        for (id, provider) in [
            ("chatgpt-web", "ChatGPT"),
            ("claude-web", "Claude"),
            ("gemini-web", "Gemini"),
            ("qwen-web", "Qwen"),
            ("kimi-web", "Kimi"),
            ("arena-web", "Arena"),
            ("deepseek-web", "DeepSeek"),
        ] {
            descriptors.push(ProviderDescriptor {
                model: id.into(),
                provider: provider.into(),
                access: AccessMode::UnapprovedWeb,
                enabled: false,
                reason: "permission and live integration not verified",
                text: false,
                streaming: false,
                native_tools: false,
                official_token_usage: false,
            });
        }
        Self { mock, descriptors }
    }
    pub fn descriptors(&self) -> &[ProviderDescriptor] {
        &self.descriptors
    }
    pub fn resolve(&self, model: &str) -> Result<Arc<dyn ProviderAdapter>, CoreError> {
        let descriptor = self
            .descriptors
            .iter()
            .find(|p| p.model == model)
            .ok_or(CoreError::UnknownModel)?;
        if !descriptor.enabled || descriptor.access != AccessMode::DeterministicFixture {
            return Err(CoreError::ProviderDisabled);
        }
        Ok(Arc::clone(&self.mock))
    }
}

pub struct MockAdapter {
    delay: Duration,
}
impl MockAdapter {
    pub fn new(delay: Duration) -> Self {
        Self { delay }
    }
}
impl Default for MockAdapter {
    fn default() -> Self {
        Self::new(Duration::from_millis(15))
    }
}

impl ProviderAdapter for MockAdapter {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            model: MOCK_MODEL.into(),
            provider: "LIBERTY fixture".into(),
            access: AccessMode::DeterministicFixture,
            enabled: true,
            reason: "local deterministic diagnostic; not an AI model",
            text: true,
            streaming: true,
            native_tools: false,
            official_token_usage: false,
        }
    }
    fn start(&self, request: TurnRequest, cancellation: CancellationToken) -> ProviderStream {
        let delay = self.delay;
        Box::pin(async_stream::stream! {
            if let Err(err) = request.validate() { yield Err(err); return; }
            let last = request.messages.iter().rev().find(|m| m.role == Role::User).map(|m| m.text.as_str()).unwrap_or("");
            let text = format!("[LIBERTY deterministic mock] {last}");
            let cap = request.output_units as usize;
            let truncated = text.chars().count() > cap;
            let chars: Vec<char> = text.chars().take(cap).collect();
            for chunk in chars.chunks(12) {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => { yield Err(CoreError::Cancelled); return; }
                    _ = tokio::time::sleep(delay) => {}
                }
                yield Ok(ProviderEvent::TextDelta(chunk.iter().collect()));
            }
            if cancellation.is_cancelled() { yield Err(CoreError::Cancelled); return; }
            yield Ok(ProviderEvent::Finished(if truncated { FinishReason::Length } else { FinishReason::Stop }));
        })
    }
}

/// Terminal events are not trusted until upstream ends; illegal extra events fail the turn.
#[derive(Default, Debug)]
pub struct EventContract {
    bytes: usize,
    finish: Option<FinishReason>,
}
impl EventContract {
    pub fn accept(&mut self, event: &ProviderEvent) -> Result<(), CoreError> {
        if self.finish.is_some() {
            return Err(CoreError::Protocol("event after terminal event"));
        }
        match event {
            ProviderEvent::TextDelta(text) => {
                self.bytes = self
                    .bytes
                    .checked_add(text.len())
                    .ok_or(CoreError::Protocol("output overflow"))?;
                if text.is_empty() || self.bytes > MAX_OUTPUT_BYTES {
                    return Err(CoreError::Protocol("empty delta or output exceeds limit"));
                }
            }
            ProviderEvent::Finished(reason) => self.finish = Some(*reason),
        }
        Ok(())
    }
    pub fn finish(self) -> Result<FinishReason, CoreError> {
        self.finish
            .ok_or(CoreError::Protocol("stream ended before a terminal event"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    fn request(text: &str, cap: u32) -> TurnRequest {
        TurnRequest {
            request_id: "local-test".into(),
            model: MOCK_MODEL.into(),
            messages: vec![Message {
                role: Role::User,
                text: text.into(),
            }],
            output_units: cap,
        }
    }
    #[test]
    fn gates_unapproved_providers() {
        let r = ProviderRegistry::new(Arc::new(MockAdapter::default()));
        assert!(matches!(
            r.resolve("chatgpt-web"),
            Err(CoreError::ProviderDisabled)
        ));
        assert!(r.resolve(MOCK_MODEL).is_ok());
        assert!(matches!(r.resolve("phantom"), Err(CoreError::UnknownModel)));
        assert_eq!(r.descriptors().iter().filter(|d| d.enabled).count(), 1);
    }
    #[test]
    fn rejects_blank_and_oversized_input() {
        assert!(request(" ", 10).validate().is_err());
        assert!(
            request(&"x".repeat(MAX_INPUT_BYTES + 1), 10)
                .validate()
                .is_err()
        );
        assert!(request("hi", 0).validate().is_err());
    }
    #[test]
    fn contract_accepts_single_terminal() {
        let mut c = EventContract::default();
        c.accept(&ProviderEvent::TextDelta("hello".into())).unwrap();
        c.accept(&ProviderEvent::Finished(FinishReason::Stop))
            .unwrap();
        assert_eq!(c.finish().unwrap(), FinishReason::Stop);
    }
    #[test]
    fn contract_rejects_duplicates_and_missing_terminal() {
        let mut c = EventContract::default();
        c.accept(&ProviderEvent::Finished(FinishReason::Stop))
            .unwrap();
        assert!(
            c.accept(&ProviderEvent::Finished(FinishReason::Stop))
                .is_err()
        );
        assert!(EventContract::default().finish().is_err());
    }
    #[test]
    fn contract_rejects_empty_and_oversized_delta() {
        let mut c = EventContract::default();
        assert!(c.accept(&ProviderEvent::TextDelta(String::new())).is_err());
        assert!(
            c.accept(&ProviderEvent::TextDelta("x".repeat(MAX_OUTPUT_BYTES + 1)))
                .is_err()
        );
    }
    #[tokio::test]
    async fn mock_stream_preserves_unicode_and_budget() {
        let a = MockAdapter::new(Duration::ZERO);
        let mut s = a.start(request("🦀 नमस्ते", 40), CancellationToken::new());
        let mut output = String::new();
        let mut c = EventContract::default();
        while let Some(e) = s.next().await {
            let e = e.unwrap();
            c.accept(&e).unwrap();
            if let ProviderEvent::TextDelta(t) = e {
                output.push_str(&t);
            }
        }
        assert_eq!(c.finish().unwrap(), FinishReason::Stop);
        assert!(output.ends_with("🦀 नमस्ते"));
    }
    #[tokio::test]
    async fn mock_cancel_before_first_delta() {
        let a = MockAdapter::default();
        let t = CancellationToken::new();
        let mut s = a.start(request("hi", 80), t.clone());
        t.cancel();
        assert_eq!(s.next().await.unwrap().unwrap_err(), CoreError::Cancelled);
        assert!(s.next().await.is_none());
    }
    #[tokio::test]
    async fn mock_finish_length() {
        let a = MockAdapter::new(Duration::ZERO);
        let mut s = a.start(request("hello", 3), CancellationToken::new());
        assert_eq!(
            s.next().await.unwrap().unwrap(),
            ProviderEvent::TextDelta("[LI".into())
        );
        assert_eq!(
            s.next().await.unwrap().unwrap(),
            ProviderEvent::Finished(FinishReason::Length)
        );
        assert!(s.next().await.is_none());
    }
}
