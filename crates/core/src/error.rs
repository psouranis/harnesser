use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io {
        context: String,
        source: std::io::Error,
    },
    Json {
        context: String,
        source: serde_json::Error,
    },
    ProfileNotFound(String),
    InvalidProfile {
        profile: String,
        message: String,
    },
    InvalidProfileId(String),
    HarnessNotFound(String),
    HarnessMismatch {
        profile: String,
        expected: String,
        found: String,
    },
    Locked(String),
    Conflict(String),
    NotRunning(String),
    Protocol(String),
    InvalidInput(String),
    UnsafePath(String),
}

impl Error {
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    pub fn json(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self::Json {
            context: context.into(),
            source,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "io",
            Self::Json { .. } => "json",
            Self::ProfileNotFound(_) => "profile_not_found",
            Self::InvalidProfile { .. } => "invalid_profile",
            Self::InvalidProfileId(_) => "invalid_profile_id",
            Self::HarnessNotFound(_) => "harness_not_found",
            Self::HarnessMismatch { .. } => "harness_mismatch",
            Self::Locked(_) => "locked",
            Self::Conflict(_) => "conflict",
            Self::NotRunning(_) => "not_running",
            Self::Protocol(_) => "protocol",
            Self::InvalidInput(_) => "invalid_input",
            Self::UnsafePath(_) => "unsafe_path",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Json { context, source } => write!(f, "{context}: {source}"),
            Self::ProfileNotFound(id) => write!(f, "profile not found: {id}"),
            Self::InvalidProfile { profile, message } => {
                write!(f, "invalid profile {profile}: {message}")
            }
            Self::InvalidProfileId(id) => write!(
                f,
                "invalid profile id {id:?}: use lowercase letters, digits and hyphens"
            ),
            Self::HarnessNotFound(id) => write!(f, "harness not found: {id}"),
            Self::HarnessMismatch {
                profile,
                expected,
                found,
            } => write!(
                f,
                "profile {profile} targets harness {found}, expected {expected}"
            ),
            Self::Locked(id) => write!(f, "profile {id} is busy"),
            Self::Conflict(message) => write!(f, "conflict: {message}"),
            Self::NotRunning(id) => write!(f, "profile {id} is not running"),
            Self::Protocol(message) => write!(f, "protocol error: {message}"),
            Self::InvalidInput(message) => write!(f, "invalid input: {message}"),
            Self::UnsafePath(message) => write!(f, "unsafe path: {message}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Self::io("io", source)
    }
}

impl From<serde_json::Error> for Error {
    fn from(source: serde_json::Error) -> Self {
        Self::json("json", source)
    }
}
