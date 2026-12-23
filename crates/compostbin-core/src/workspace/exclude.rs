use crate::error::InvalidExclude;
use glob::Pattern;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Base {
  Home,
  Root,
  /// The project directory and every mounted path.
  Tree,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Segment {
  AnyDepth,
  Name(Pattern),
}

/// A `[workspace] exclude` entry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(into = "String", try_from = "String")]
pub struct ExcludePattern {
  pub(super) base: Base,
  /// Prefixed with `!`: re-includes a path that an earlier pattern excluded.
  pub(super) negated: bool,
  raw: String,
  pub(super) segments: Vec<Segment>,
}

/// `names` are the components of a path relative to the pattern's base.
pub(super) fn matches(segments: &[Segment], names: &[Cow<str>]) -> bool {
  match segments.split_first() {
    None => names.is_empty(),
    Some((Segment::AnyDepth, rest)) => (0..=names.len()).any(|skipped| matches(rest, &names[skipped..])),
    Some((Segment::Name(pattern), rest)) => names
      .split_first()
      .is_some_and(|(name, names)| pattern.matches(name) && matches(rest, names)),
  }
}

/// Whether a descendant of the directory `names` could match.
pub(super) fn may_match_under(segments: &[Segment], names: &[Cow<str>]) -> bool {
  match segments.split_first() {
    None => false,
    Some((Segment::AnyDepth, _)) => true,
    Some((Segment::Name(pattern), rest)) => names
      .split_first()
      .is_none_or(|(name, names)| pattern.matches(name) && may_match_under(rest, names)),
  }
}

impl TryFrom<String> for ExcludePattern {
  type Error = InvalidExclude;

  fn try_from(raw: String) -> Result<Self, Self::Error> {
    let invalid = |reason| InvalidExclude {
      pattern: raw.clone(),
      reason,
    };

    let (negated, pattern) = match raw.strip_prefix('!') {
      Some(pattern) => (true, pattern),
      None => (false, raw.as_str()),
    };
    let (base, path) = if let Some(path) = pattern.strip_prefix("~/") {
      (Base::Home, path)
    } else if let Some(path) = pattern.strip_prefix('/') {
      (Base::Root, path)
    } else {
      (Base::Tree, pattern)
    };

    let segments = path
      .split('/')
      .filter(|name| !matches!(*name, "" | "."))
      .map(|name| match name {
        "**" => Ok(Segment::AnyDepth),
        ".." => Err(invalid("`..` is not supported")),
        name => Pattern::new(name)
          .map(Segment::Name)
          .map_err(|error| invalid(error.msg)),
      })
      .collect::<Result<Vec<_>, _>>()?;

    if segments.is_empty() {
      return Err(invalid("the path is empty"));
    }

    Ok(Self {
      base,
      negated,
      raw,
      segments,
    })
  }
}

impl From<ExcludePattern> for String {
  fn from(pattern: ExcludePattern) -> Self {
    pattern.raw
  }
}

impl fmt::Display for ExcludePattern {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    formatter.write_str(&self.raw)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn pattern(raw: &str) -> ExcludePattern {
    ExcludePattern::try_from(raw.to_string()).expect("the pattern should parse")
  }

  fn names(path: &str) -> Vec<Cow<'_, str>> {
    path
      .split('/')
      .filter(|name| !name.is_empty())
      .map(Cow::from)
      .collect()
  }

  #[test]
  fn matches_paths_relative_to_the_base() {
    for (raw, path, expected) in [
      ("node_modules", "node_modules", true),
      ("node_modules", "packages/a/node_modules", false),
      ("node_modules/", "node_modules", true),
      ("./node_modules", "node_modules", true),
      ("**/node_modules", "node_modules", true),
      ("**/node_modules", "packages/a/node_modules", true),
      ("packages/*/dist", "packages/a/dist", true),
      ("packages/*/dist", "packages/a/b/dist", false),
      ("packages/**/dist", "packages/a/b/dist", true),
      ("build/**", "build", true),
      (".env*", ".env.local", true),
      (".env", ".env.local", false),
    ] {
      assert_eq!(
        matches(&pattern(raw).segments, &names(path)),
        expected,
        "{raw} against {path}"
      );
    }
  }

  #[test]
  fn prunes_directories_that_cannot_contain_a_match() {
    for (raw, directory, expected) in [
      ("target", "", true),
      ("target", "src", false),
      ("a/b/c", "a/b", true),
      ("a/b/c", "a/x", false),
      ("a/**/c", "a/x/y", true),
      ("**/node_modules", "anything/at/all", true),
    ] {
      assert_eq!(
        may_match_under(&pattern(raw).segments, &names(directory)),
        expected,
        "{raw} under {directory:?}"
      );
    }
  }

  #[test]
  fn parses_the_base_and_negation() {
    for (raw, base, negated) in [
      ("target", Base::Tree, false),
      ("!target", Base::Tree, true),
      ("~/work/target", Base::Home, false),
      ("!/opt/target", Base::Root, true),
    ] {
      let pattern = pattern(raw);

      assert_eq!((pattern.base, pattern.negated), (base, negated), "{raw}");
      assert_eq!(String::from(pattern), raw);
    }
  }

  #[test]
  fn rejects_invalid_patterns() {
    for raw in ["", "!", "/", "../sibling", "a[", "a**"] {
      let error = ExcludePattern::try_from(raw.to_string()).expect_err(raw);

      assert!(error.to_string().contains(&format!("\"{raw}\"")), "{error}");
    }
  }
}
