use std::error::Error;
use std::fmt;

#[derive(Debug)]
pub enum EngineError {
  Failed {
    action: String,
    message: String,
  },
  /// A prerequisite is missing or unreadable.
  Unavailable {
    action: String,
    message: String,
  },
}

impl EngineError {
  pub fn failed(action: impl Into<String>, message: impl fmt::Display) -> Self {
    Self::Failed {
      action: action.into(),
      message: message.to_string(),
    }
  }

  pub fn unavailable(action: impl Into<String>, message: impl fmt::Display) -> Self {
    Self::Unavailable {
      action: action.into(),
      message: message.to_string(),
    }
  }
}

impl fmt::Display for EngineError {
  fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Failed { action, message } => write!(formatter, "could not {action}: {message}"),
      Self::Unavailable { action, message } => write!(formatter, "cannot {action}: {message}"),
    }
  }
}

impl Error for EngineError {}

impl From<containerization_framework::Error> for EngineError {
  fn from(error: containerization_framework::Error) -> Self {
    match error {
      containerization_framework::Error::Swift { action, error } => Self::failed(action, error),
      containerization_framework::Error::Failed { action, message } => Self::Failed { action, message },
      containerization_framework::Error::Unavailable { action, message } => Self::Unavailable { action, message },
      other => Self::Failed {
        action: other.action().to_string(),
        message: other.to_string(),
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use containerization_framework::error::SwiftError;

  #[test]
  fn says_what_was_attempted_and_what_it_said() {
    assert_eq!(
      EngineError::failed("boot compostbin-cb", "no kernel at /nowhere").to_string(),
      "could not boot compostbin-cb: no kernel at /nowhere"
    );
    assert_eq!(
      EngineError::unavailable("read the image store", "it has never been built").to_string(),
      "cannot read the image store: it has never been built"
    );
  }

  #[test]
  fn takes_a_framework_error_as_its_own() {
    let error = EngineError::from(containerization_framework::Error::Unavailable {
      action: "boot cb".to_string(),
      message: "no kernel".to_string(),
    });

    assert!(matches!(error, EngineError::Unavailable { .. }));
    assert_eq!(error.to_string(), "cannot boot cb: no kernel");
  }

  #[test]
  fn names_the_action_of_a_swift_error_once() {
    let error = EngineError::from(containerization_framework::Error::Swift {
      action: "pull alpine".to_string(),
      error: SwiftError::Other("timed out".to_string()),
    });

    assert!(matches!(error, EngineError::Failed { .. }));
    assert_eq!(error.to_string(), "could not pull alpine: timed out");
  }
}
