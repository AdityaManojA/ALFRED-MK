//! One error type. `say` is a finished sentence: safe and useful to speak.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Speak it as it is (Python's AlfredError / ToolError).
    User,
    /// The platform cannot do this ("That is not supported on this system.").
    Unsupported,
    /// Only the user can fix it: a permission, a password field (PageError/AXError.needs_user).
    NeedsUser,
    /// A bug or an I/O failure: the registry wraps it as "Tool '<name>' failed: <say>".
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlfredError {
    pub kind: ErrorKind,
    pub say: String,
}
pub type Res<T> = Result<T, AlfredError>;

impl AlfredError {
    pub fn user(say: impl Into<String>) -> Self {
        Self { kind: ErrorKind::User, say: say.into() }
    }
    pub fn needs_user(say: impl Into<String>) -> Self {
        Self { kind: ErrorKind::NeedsUser, say: say.into() }
    }
    pub fn internal(say: impl Into<String>) -> Self {
        Self { kind: ErrorKind::Internal, say: say.into() }
    }
    pub fn unsupported() -> Self {
        Self { kind: ErrorKind::Unsupported, say: "That is not supported on this system.".into() }
    }
}
impl fmt::Display for AlfredError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.say)
    }
}
impl std::error::Error for AlfredError {}
impl From<std::io::Error> for AlfredError {
    fn from(e: std::io::Error) -> Self {
        Self::internal(e.to_string())
    }
}
impl From<serde_json::Error> for AlfredError {
    fn from(e: serde_json::Error) -> Self {
        Self::internal(e.to_string())
    }
}

/// `return Err(user!("I found no {thing}."))` and `bail!("Which one?")`.
#[macro_export]
macro_rules! user {
    ($($t:tt)*) => { $crate::AlfredError::user(format!($($t)*)) };
}
#[macro_export]
macro_rules! bail {
    ($($t:tt)*) => { return Err($crate::AlfredError::user(format!($($t)*))) };
}
