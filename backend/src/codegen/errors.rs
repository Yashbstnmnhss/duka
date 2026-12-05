use duka_macros::ThatError;

#[derive(ThatError, Debug, Clone, PartialEq)]
pub enum DukaCodegenError {
    #[error("Caught unsolved label")]
    UnsolvedLabel,
    #[error("Unsupported feature: {}")]
    UnsupportedFeature(String),
    #[error("Invalid address: {}")]
    InvalidAddress(usize),
    #[error("Invalid jumping position: from {from} to {to}")]
    InvalidJumpPosition { from: usize, to: usize },
    #[error("No 'take' found after {}")]
    ExpectedTake(String),
    #[error("Found alone 'take'")]
    AloneTake,
}
