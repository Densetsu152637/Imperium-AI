//! `WebFetch(domain:...)` patterns: a hostname match, case-insensitive, trailing dot ignored.
//!
//! - `example.com` matches that host only.
//! - `*.example.com` matches any subdomain at any depth, not the apex.
//! - `*` alone matches every host.
//! - Any other `*` stands for text between two dots, never across one, so `example.*` matches
//!   `example.org` but not `example.evil.com`.

/// A parsed domain pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainPattern {
    /// Lower-cased labels of the pattern, without a trailing dot.
    labels: Vec<String>,
    /// The pattern began with `*.`: any number of labels may precede the rest.
    any_prefix: bool,
    /// The whole pattern is `*`.
    all: bool,
}

impl DomainPattern {
    /// Parses the specifier of a `WebFetch` rule, which must start with `domain:`.
    ///
    /// # Errors
    ///
    /// Returns a message when the `domain:` prefix or the host pattern is missing, or the
    /// pattern holds characters a hostname cannot.
    pub fn parse(specifier: &str) -> Result<Self, String> {
        let host = specifier
            .trim()
            .strip_prefix("domain:")
            .ok_or_else(|| "a WebFetch rule takes `domain:<host>`".to_string())?
            .trim()
            .to_ascii_lowercase();
        let host = host.trim_end_matches('.');
        if host.is_empty() {
            return Err("the domain is empty".to_string());
        }
        if host
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '*')))
        {
            return Err(format!("`{host}` is not a hostname pattern"));
        }
        if host == "*" {
            return Ok(Self {
                labels: Vec::new(),
                any_prefix: false,
                all: true,
            });
        }
        let (any_prefix, rest) = match host.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, host),
        };
        let labels: Vec<String> = rest.split('.').map(str::to_string).collect();
        if labels.iter().any(String::is_empty) {
            return Err(format!("`{host}` has an empty label"));
        }
        Ok(Self {
            labels,
            any_prefix,
            all: false,
        })
    }

    /// Whether `host` (a hostname without port) is covered.
    #[must_use]
    pub fn matches(&self, host: &str) -> bool {
        if self.all {
            return true;
        }
        let host = host.trim().to_ascii_lowercase();
        let host = host.trim_end_matches('.');
        let labels: Vec<&str> = host.split('.').collect();
        if labels.iter().any(|label| label.is_empty()) {
            return false;
        }
        let wanted = self.labels.len();
        if self.any_prefix {
            // At least one label before the pattern's own.
            if labels.len() <= wanted {
                return false;
            }
        } else if labels.len() != wanted {
            return false;
        }
        let tail = &labels[labels.len() - wanted..];
        self.labels
            .iter()
            .zip(tail)
            .all(|(pattern, label)| label_matches(pattern, label))
    }
}

/// One label against a pattern label whose `*` matches any run of characters but a dot.
fn label_matches(pattern: &str, label: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == label;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if label.len() < first.len() + last.len() || !label.starts_with(first) || !label.ends_with(last)
    {
        return false;
    }
    let mut rest = &label[first.len()..label.len() - last.len()];
    for middle in &parts[1..parts.len() - 1] {
        match rest.find(middle) {
            Some(at) => rest = &rest[at + middle.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(pattern: &str, host: &str) -> bool {
        DomainPattern::parse(&format!("domain:{pattern}"))
            .unwrap()
            .matches(host)
    }

    #[test]
    fn an_exact_domain_covers_only_that_host() {
        assert!(hit("example.com", "example.com"));
        assert!(hit("example.com", "EXAMPLE.com"));
        assert!(hit("example.com.", "example.com"));
        assert!(hit("example.com", "example.com."));
        assert!(!hit("example.com", "api.example.com"));
        assert!(!hit("example.com", "notexample.com"));
    }

    #[test]
    fn a_leading_star_covers_subdomains_at_any_depth_but_not_the_apex() {
        assert!(hit("*.example.com", "api.example.com"));
        assert!(hit("*.example.com", "a.b.example.com"));
        assert!(!hit("*.example.com", "example.com"));
        assert!(!hit("*.example.com", "badexample.com"));
        assert!(!hit("*.example.com", "example.com.evil.net"));
    }

    #[test]
    fn a_bare_star_covers_every_host() {
        assert!(hit("*", "anything.test"));
    }

    #[test]
    fn other_stars_never_cross_a_dot() {
        assert!(hit("example.*", "example.org"));
        assert!(!hit("example.*", "example.evil.com"));
        assert!(hit("api.*.example.com", "api.eu.example.com"));
        assert!(!hit("api.*.example.com", "api.eu.west.example.com"));
        assert!(hit("docs-*.example.com", "docs-v2.example.com"));
        assert!(!hit("docs-*.example.com", "docs.example.com"));
    }

    #[test]
    fn malformed_domains_are_errors() {
        assert!(DomainPattern::parse("example.com").is_err());
        assert!(DomainPattern::parse("domain:").is_err());
        assert!(DomainPattern::parse("domain:a..b").is_err());
        assert!(DomainPattern::parse("domain:exa mple.com").is_err());
        assert!(DomainPattern::parse("domain:https://example.com").is_err());
    }
}
