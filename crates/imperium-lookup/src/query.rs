//! Query neutralisation and routing (plan D4). A query is plain text: it is split into
//! alphanumeric tokens and each token is quoted, so an FTS operator in a query is a literal
//! word. No query text is ever interpolated into SQL.

use serde::{Deserialize, Serialize};

use crate::text::norm;

/// Which packs a call searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KindFilter {
    /// Route by the shape of the query.
    #[default]
    Auto,
    /// Dictionary packs only.
    Word,
    /// API packs only.
    Api,
}

/// A query ready for the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPlan {
    /// Lower-case alphanumeric tokens, at most `max_query_tokens`.
    pub tokens: Vec<String>,
    /// The normalised whole query, for the exact-headword stage (`vec::push()` is `vec::push`).
    pub exact: String,
    /// The last path segment of the query, for the exact stage on a bare name.
    pub last: String,
}

impl QueryPlan {
    /// Builds a plan from a query that already passed the length check.
    pub fn new(query: &str, max_tokens: usize) -> Self {
        let tokens: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .take(max_tokens)
            .map(norm)
            .collect();
        let exact = norm(query.trim().trim_end_matches("()"));
        let last = crate::text::last_segment(&exact);
        Self {
            tokens,
            exact,
            last,
        }
    }

    /// The FTS5 expression over the given columns: every token quoted (so `OR`, `NEAR`, `*`
    /// and `-` are literals), the last token a prefix when `prefix` and at least 2 characters.
    pub fn fts(&self, columns: &str, prefix: bool) -> Option<String> {
        if self.tokens.is_empty() {
            return None;
        }
        let last = self.tokens.len() - 1;
        let parts: Vec<String> = self
            .tokens
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let star = prefix && i == last && t.chars().count() >= 2;
                format!("\"{t}\"{}", if star { "*" } else { "" })
            })
            .collect();
        Some(format!("{{{columns}}} : ({})", parts.join(" ")))
    }

    /// The same expression over every column.
    pub fn fts_all(&self) -> Option<String> {
        if self.tokens.is_empty() {
            return None;
        }
        let parts: Vec<String> = self.tokens.iter().map(|t| format!("\"{t}\"")).collect();
        Some(format!("({})", parts.join(" ")))
    }
}

/// True when the query looks like an API path: `::`, a dot between names, or call parentheses.
pub fn is_path_like(query: &str) -> bool {
    let q = query.trim();
    if q.contains("::") || q.contains('(') || q.contains(')') {
        return true;
    }
    !q.contains(char::is_whitespace)
        && q.split('.').count() > 1
        && q.split('.').all(|part| !part.is_empty())
}
