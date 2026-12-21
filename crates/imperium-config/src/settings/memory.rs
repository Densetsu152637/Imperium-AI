use super::*;

/// Global memory and environments' `Memory.md` (see docs/17-memory.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MemorySettings {
    pub enabled: bool,
    /// Whether agents may save memories in each scope: `auto`, `ask`, or `off`.
    pub write: MemoryWrite,
    /// Add the best-matching memories to each message before the root agent sees it.
    pub recall: bool,
    pub max_index_tokens: usize,
    pub max_recall_tokens: usize,
    /// Index session journals in the background for `session.search` and offer agents the
    /// `search_sessions` tool.
    pub session_search: bool,
    /// Which sessions an agent's `search_sessions` reaches: its own environment, or every
    /// environment.
    pub session_search_scope: SessionSearchScope,
    /// A model table id (or `<endpoint>:<model>`) of an embedding model on an OpenAI-compatible
    /// endpoint; empty means keyword search only.
    pub embedding_model: String,
}

impl Default for MemorySettings {
    fn default() -> Self {
        MemorySettings {
            enabled: true,
            write: MemoryWrite::default(),
            recall: true,
            max_index_tokens: 1500,
            max_recall_tokens: 1500,
            session_search: true,
            session_search_scope: SessionSearchScope::Environment,
            embedding_model: String::new(),
        }
    }
}

/// Which sessions an agent's `search_sessions` tool reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSearchScope {
    /// Sessions in the agent's own environment (or, outside any environment, its folder).
    Environment,
    /// Sessions in every environment.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MemoryWrite {
    pub global: WritePolicy,
    /// An environment's `Memory.md`, which also holds what used to be the project's private
    /// and shared memory (see docs/17-memory.md#environment-memory-implemented). The older
    /// `project` and `project_private` keys are ignored.
    pub environment: WritePolicy,
}

impl Default for MemoryWrite {
    fn default() -> Self {
        MemoryWrite {
            global: WritePolicy::Ask,
            environment: WritePolicy::Ask,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WritePolicy {
    Auto,
    Ask,
    Off,
}
