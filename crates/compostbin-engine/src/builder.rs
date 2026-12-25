use crate::error::EngineError;
use crate::model::BuildPlan;

pub trait Builder {
  /// In order, so a plan may use an earlier one's image as its base.
  fn build(&self, plans: &[BuildPlan]) -> Result<(), EngineError>;

  /// Idempotent.
  fn provision(&self) -> Result<(), EngineError>;
}
