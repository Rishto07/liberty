//! Continuous multi-turn session orchestration state machine (LIBERTY v0.8.0 · PROMETHEUS).
//! Enforces strict turn state transitions, prevents duplicate/stale/cross-session/replay submissions,
//! and stores metadata only (never persists raw conversation content to disk by default).
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const MAX_SESSIONS: usize = 64;
pub const DEFAULT_HANDOFF_TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TurnState {
    Created,
    WaitingForReview,
    WaitingForResponse,
    ResponseValidated,
    Delivered,
    Completed,
    Failed,
    Cancelled,
    Expired,
}

impl TurnState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Expired
        )
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        if self.is_terminal() {
            return false;
        }
        matches!(
            (self, next),
            (Self::Created, Self::WaitingForReview)
                | (Self::WaitingForReview, Self::WaitingForResponse)
                | (Self::WaitingForResponse, Self::ResponseValidated)
                | (Self::ResponseValidated, Self::Delivered)
                | (Self::Delivered, Self::Completed)
                | (_, Self::Failed)
                | (_, Self::Cancelled)
                | (_, Self::Expired)
        )
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SessionTurnRecord {
    pub turn_id: String,
    pub session_id: String,
    pub sequence: u64,
    pub state: TurnState,
    pub provider_id: String,
    pub created_at_ms: u64,
    pub expires_in_secs: u64,
    pub response_sha256: Option<String>,
}

struct TurnEntry {
    record: SessionTurnRecord,
    deadline: Instant,
    replied: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionSnapshot {
    pub session_id: String,
    pub provider_id: String,
    pub created_at_ms: u64,
    pub active: bool,
    pub turn_count: usize,
    pub turns: Vec<SessionTurnRecord>,
}

struct SessionEntry {
    session_id: String,
    provider_id: String,
    created_at_ms: u64,
    active: bool,
    next_seq: u64,
    turns: Vec<TurnEntry>,
    seen_nonces: HashSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionError {
    NotFound,
    Closed,
    InvalidId,
    InvalidTransition,
    DuplicateReply,
    CrossSessionMismatch,
    ReplayDetected,
    Expired,
    CapacityExceeded,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn valid_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' || b == b'/')
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Default)]
pub struct SessionStore {
    sessions: HashMap<String, SessionEntry>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_session(
        &mut self,
        session_id: String,
        provider_id: String,
    ) -> Result<SessionSnapshot, SessionError> {
        if !valid_id(&session_id) || !valid_provider_id(&provider_id) {
            return Err(SessionError::InvalidId);
        }
        if self.sessions.contains_key(&session_id) {
            return Err(SessionError::ReplayDetected);
        }
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(SessionError::CapacityExceeded);
        }
        let entry = SessionEntry {
            session_id: session_id.clone(),
            provider_id,
            created_at_ms: now_ms(),
            active: true,
            next_seq: 1,
            turns: Vec::new(),
            seen_nonces: HashSet::new(),
        };
        let snap = Self::to_snapshot(&entry);
        self.sessions.insert(session_id, entry);
        Ok(snap)
    }

    pub fn create_turn(
        &mut self,
        session_id: &str,
        turn_id: String,
        ttl: Duration,
    ) -> Result<SessionTurnRecord, SessionError> {
        if !valid_id(session_id) || !valid_id(&turn_id) {
            return Err(SessionError::InvalidId);
        }
        // Prevent cross-session turn_id reuse / replay
        if self
            .sessions
            .values()
            .any(|s| s.turns.iter().any(|t| t.record.turn_id == turn_id))
        {
            return Err(SessionError::ReplayDetected);
        }
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or(SessionError::NotFound)?;
        if !session.active {
            return Err(SessionError::Closed);
        }
        let seq = session.next_seq;
        session.next_seq += 1;
        let rec = SessionTurnRecord {
            turn_id,
            session_id: session.session_id.clone(),
            sequence: seq,
            state: TurnState::Created,
            provider_id: session.provider_id.clone(),
            created_at_ms: now_ms(),
            expires_in_secs: ttl.as_secs(),
            response_sha256: None,
        };
        session.turns.push(TurnEntry {
            record: rec.clone(),
            deadline: Instant::now() + ttl,
            replied: false,
        });
        Ok(rec)
    }

    pub fn transition(
        &mut self,
        session_id: &str,
        turn_id: &str,
        next: TurnState,
    ) -> Result<SessionTurnRecord, SessionError> {
        if !valid_id(session_id) || !valid_id(turn_id) {
            return Err(SessionError::InvalidId);
        }
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or(SessionError::NotFound)?;
        let turn = session
            .turns
            .iter_mut()
            .find(|t| t.record.turn_id == turn_id)
            .ok_or(SessionError::CrossSessionMismatch)?;
        if !turn.record.state.is_terminal() && Instant::now() >= turn.deadline {
            turn.record.state = TurnState::Expired;
            if next != TurnState::Expired {
                return Err(SessionError::Expired);
            }
        }
        if !turn.record.state.can_transition_to(next) {
            return Err(SessionError::InvalidTransition);
        }
        turn.record.state = next;
        Ok(turn.record.clone())
    }

    /// Records a one-time validated response with replay-nonce protection.
    pub fn record_reply(
        &mut self,
        session_id: &str,
        turn_id: &str,
        nonce: &str,
        response_sha256: String,
    ) -> Result<SessionTurnRecord, SessionError> {
        if !valid_id(session_id) || !valid_id(turn_id) || !valid_id(nonce) {
            return Err(SessionError::InvalidId);
        }
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or(SessionError::NotFound)?;
        if session.seen_nonces.contains(nonce) {
            return Err(SessionError::ReplayDetected);
        }
        let turn = session
            .turns
            .iter_mut()
            .find(|t| t.record.turn_id == turn_id)
            .ok_or(SessionError::CrossSessionMismatch)?;
        if !turn.record.state.is_terminal() && Instant::now() >= turn.deadline {
            turn.record.state = TurnState::Expired;
            return Err(SessionError::Expired);
        }
        if turn.replied {
            return Err(SessionError::DuplicateReply);
        }
        if !turn
            .record
            .state
            .can_transition_to(TurnState::ResponseValidated)
        {
            return Err(SessionError::InvalidTransition);
        }
        turn.replied = true;
        turn.record.state = TurnState::ResponseValidated;
        turn.record.response_sha256 = Some(response_sha256);
        session.seen_nonces.insert(nonce.to_string());
        Ok(turn.record.clone())
    }

    pub fn close_session(&mut self, session_id: &str) -> Result<SessionSnapshot, SessionError> {
        let session = self
            .sessions
            .get_mut(session_id)
            .ok_or(SessionError::NotFound)?;
        session.active = false;
        for turn in &mut session.turns {
            if !turn.record.state.is_terminal() {
                turn.record.state = TurnState::Cancelled;
            }
        }
        Ok(Self::to_snapshot(session))
    }

    pub fn get(&self, session_id: &str) -> Option<SessionSnapshot> {
        self.sessions.get(session_id).map(Self::to_snapshot)
    }

    pub fn list(&self) -> Vec<SessionSnapshot> {
        let mut out: Vec<_> = self.sessions.values().map(Self::to_snapshot).collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
        out
    }

    fn to_snapshot(entry: &SessionEntry) -> SessionSnapshot {
        let now = Instant::now();
        let turns = entry
            .turns
            .iter()
            .map(|t| {
                let mut rec = t.record.clone();
                if !rec.state.is_terminal() {
                    if now >= t.deadline {
                        rec.state = TurnState::Expired;
                        rec.expires_in_secs = 0;
                    } else {
                        rec.expires_in_secs = (t.deadline - now).as_secs();
                    }
                } else {
                    rec.expires_in_secs = 0;
                }
                rec
            })
            .collect();
        SessionSnapshot {
            session_id: entry.session_id.clone(),
            provider_id: entry.provider_id.clone(),
            created_at_ms: entry.created_at_ms,
            active: entry.active,
            turn_count: entry.turns.len(),
            turns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_lifecycle_enforces_transitions_and_blocks_replay_and_duplicates() {
        let mut store = SessionStore::new();
        store
            .create_session("sess-1".into(), "liberty/manual-handoff-v1".into())
            .unwrap();
        store
            .create_session("sess-2".into(), "liberty/mock-v1".into())
            .unwrap();

        let t1 = store
            .create_turn("sess-1", "turn-a".into(), Duration::from_secs(60))
            .unwrap();
        assert_eq!(t1.state, TurnState::Created);
        assert_eq!(t1.sequence, 1);

        // Cross-session access rejected
        assert_eq!(
            store.transition("sess-2", "turn-a", TurnState::WaitingForReview),
            Err(SessionError::CrossSessionMismatch)
        );
        // Skipping WaitingForReview rejected
        assert_eq!(
            store.transition("sess-1", "turn-a", TurnState::WaitingForResponse),
            Err(SessionError::InvalidTransition)
        );

        store
            .transition("sess-1", "turn-a", TurnState::WaitingForReview)
            .unwrap();
        store
            .transition("sess-1", "turn-a", TurnState::WaitingForResponse)
            .unwrap();

        store
            .record_reply("sess-1", "turn-a", "nonce-1", "abc123".into())
            .unwrap();
        // Duplicate reply rejected
        assert_eq!(
            store.record_reply("sess-1", "turn-a", "nonce-2", "def456".into()),
            Err(SessionError::DuplicateReply)
        );

        // Replay of nonce rejected on turn 2
        store
            .create_turn("sess-1", "turn-b".into(), Duration::from_secs(60))
            .unwrap();
        store
            .transition("sess-1", "turn-b", TurnState::WaitingForReview)
            .unwrap();
        store
            .transition("sess-1", "turn-b", TurnState::WaitingForResponse)
            .unwrap();
        assert_eq!(
            store.record_reply("sess-1", "turn-b", "nonce-1", "zzz".into()),
            Err(SessionError::ReplayDetected)
        );

        // Finish turn-a
        store
            .transition("sess-1", "turn-a", TurnState::Delivered)
            .unwrap();
        store
            .transition("sess-1", "turn-a", TurnState::Completed)
            .unwrap();
        // Close cancels remaining pending turn-b
        let closed = store.close_session("sess-1").unwrap();
        assert!(!closed.active);
        assert_eq!(closed.turns[0].state, TurnState::Completed);
        assert_eq!(closed.turns[1].state, TurnState::Cancelled);
    }

    #[test]
    fn expired_turn_rejects_late_reply() {
        let mut store = SessionStore::new();
        store
            .create_session("sess-exp".into(), "liberty/manual-handoff-v1".into())
            .unwrap();
        store
            .create_turn("sess-exp", "turn-exp".into(), Duration::from_millis(1))
            .unwrap();
        store
            .transition("sess-exp", "turn-exp", TurnState::WaitingForReview)
            .unwrap();
        store
            .transition("sess-exp", "turn-exp", TurnState::WaitingForResponse)
            .unwrap();
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(
            store.record_reply("sess-exp", "turn-exp", "n1", "hash".into()),
            Err(SessionError::Expired)
        );
    }
}
