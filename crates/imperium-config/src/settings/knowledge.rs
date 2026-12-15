use super::*;

/// `[context]`: how agents manage their context windows (see docs/03-agent-engine.md).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ContextSettings {
    /// Compact an agent's conversation mid-turn when the next model call would read this share
    /// of its model's context window (0.85 is 85%); 0 turns it off.
    pub auto_compact_at: f64,
}

impl Default for ContextSettings {
    fn default() -> Self {
        ContextSettings {
            auto_compact_at: 0.85,
        }
    }
}

/// `[knowledge]`: knowledge agents (see docs/21-knowledge-agents.md#settings).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct KnowledgeSettings {
    /// Whether agents may keep subagents as knowledge agents and ask them questions.
    pub enabled: bool,
    /// Most knowledge agents one session keeps.
    pub max_per_session: u32,
    /// Forks answering one knowledge agent's questions at once; a local model always uses 1.
    pub parallel_answers: u32,
    /// Most model calls one answer may make.
    pub answer_max_steps: u32,
    /// Most questions one agent may ask in one turn.
    pub max_questions_per_turn: u32,
    /// Share of the model's window kept free for answers when an agent is promoted (0.25 is
    /// 25%).
    pub answer_reserve: f64,
    /// Share of a local model's saved-slot cache the knowledge agents' slots may take (stage 2).
    pub slot_cache_share: f64,
    /// Share of a card's file sources that changed since they were read above which answers are
    /// marked degraded.
    pub stale_threshold: f64,
    /// Seconds a question waits for its answer unless the call asks for another time; a call
    /// may ask for at most 600.
    pub default_timeout_s: u32,
}

impl Default for KnowledgeSettings {
    fn default() -> Self {
        KnowledgeSettings {
            enabled: true,
            max_per_session: 4,
            parallel_answers: 2,
            answer_max_steps: 6,
            max_questions_per_turn: 20,
            answer_reserve: 0.25,
            slot_cache_share: 0.5,
            stale_threshold: 0.3,
            default_timeout_s: 300,
        }
    }
}
