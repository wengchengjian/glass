//! Validated domain identifier newtypes and source slugs.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Unique identifier of a physical or virtual host running `glass-host`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct HostId(String);

impl HostId {
    /// Creates a validated [`HostId`] from a non-empty string.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidIdError`] if the trimmed string is empty.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, InvalidIdError> {
        let value = raw.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(InvalidIdError("host id must not be empty"));
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Borrows the inner string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Unique identifier of a logical worker running inside a host process.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct WorkerId(String);

impl WorkerId {
    /// Creates a validated [`WorkerId`] from a non-empty string.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidIdError`] if the trimmed string is empty.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, InvalidIdError> {
        let value = raw.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(InvalidIdError("worker id must not be empty"));
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Borrows the inner string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Unique identifier of a platform credential stored by `glass-master`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct CredentialId(String);

impl CredentialId {
    /// Creates a validated [`CredentialId`] from a non-empty string.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidIdError`] if the trimmed string is empty.
    pub fn try_new(raw: impl Into<String>) -> Result<Self, InvalidIdError> {
        let value = raw.into();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(InvalidIdError("credential id must not be empty"));
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Borrows the inner string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CredentialId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Unique identifier of a crawl task issued by `glass-master`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct TaskId(pub u64);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Supported marketplace data sources.
///
/// This open-source shell ships two neutral demo sources. Implement a real
/// marketplace by adding a variant here plus a matching `Marketplace` adapter in
/// `glass-host`, or by replacing this enum with a string-backed identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Source {
    /// Synthetic demo marketplace.
    #[serde(rename = "demo-market")]
    DemoMarket,
    /// Synthetic demo exchange.
    #[serde(rename = "demo-exchange")]
    DemoExchange,
}

impl Source {
    /// Every supported source, in UI order.
    pub const ALL: [Self; 2] = [Self::DemoMarket, Self::DemoExchange];

    /// Returns the canonical lowercase source slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DemoMarket => "demo-market",
            Self::DemoExchange => "demo-exchange",
        }
    }

    /// Returns the display name rendered by the UI.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::DemoMarket => "Demo Market",
            Self::DemoExchange => "Demo Exchange",
        }
    }

    /// Returns the display name for a slug (`Unknown source` when unsupported).
    #[must_use]
    pub fn display_name_for(slug: &str) -> &'static str {
        Self::parse_str(slug).map_or("Unknown source", Self::display_name)
    }

    /// Whether crawling this source needs a real browser.
    ///
    /// The demo adapters read local fixtures, so they need no browser.
    #[must_use]
    pub const fn requires_browser(self) -> bool {
        false
    }

    /// Built-in per-request pacing (ms) used when the operator sets no interval.
    #[must_use]
    pub const fn default_rate_ms(self) -> u64 {
        500
    }

    /// Default platform qualifier stored on new crawl targets.
    #[must_use]
    pub const fn default_platform(self) -> &'static str {
        ""
    }

    /// Parses a source slug (case-insensitive).
    ///
    /// # Errors
    ///
    /// Returns [`InvalidIdError`] if the string is not a recognized source.
    pub fn parse_str(raw: &str) -> Result<Self, InvalidIdError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "demo-market" | "demo" => Ok(Self::DemoMarket),
            "demo-exchange" => Ok(Self::DemoExchange),
            _ => Err(InvalidIdError("unsupported source slug")),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when constructing an identifier fails validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidIdError(&'static str);

impl fmt::Display for InvalidIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidIdError {}

#[cfg(test)]
mod tests {
    use super::Source;

    #[test]
    fn all_sources_round_trip_and_are_fully_listed() {
        for source in Source::ALL {
            assert_eq!(Source::parse_str(source.as_str()), Ok(source));
            assert_ne!(source.display_name(), "Unknown source");
        }
        let slugs: Vec<&str> = Source::ALL.iter().map(|source| source.as_str()).collect();
        let mut unique = slugs.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), slugs.len(), "Source::ALL lists a slug twice");
        assert_eq!(Source::display_name_for("mystery"), "Unknown source");
    }

    #[test]
    fn demo_sources_are_neutral_and_need_no_browser() {
        for source in Source::ALL {
            assert!(!source.requires_browser());
            assert_eq!(source.default_rate_ms(), 500);
            assert_eq!(source.default_platform(), "");
        }
        assert_eq!(Source::parse_str("demo"), Ok(Source::DemoMarket));
    }

    #[test]
    fn serde_slugs_match_as_str() {
        for source in Source::ALL {
            let encoded = serde_json::to_string(&source).expect("serialize source");
            assert_eq!(encoded, format!("\"{}\"", source.as_str()));
        }
    }
}
