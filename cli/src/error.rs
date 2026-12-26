use thiserror::Error;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("{message}")]
    AuthRequired { code: String, message: String },

    #[error("{message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },

    #[error("{0}")]
    InvalidArgs(String),

    #[error("{0}")]
    Message(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl CliError {
    pub fn auth_required(message: impl Into<String>) -> Self {
        Self::AuthRequired {
            code: "auth_required".to_string(),
            message: message.into(),
        }
    }

    pub fn auth_with_code(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::AuthRequired {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn api(status: u16, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Api {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::AuthRequired { .. } => 2,
            _ => 1,
        }
    }

    pub fn error_code(&self) -> &str {
        match self {
            Self::AuthRequired { code, .. } => code.as_str(),
            Self::Api { code, .. } => code.as_str(),
            Self::InvalidArgs(_) => "invalid_args",
            Self::Message(_) | Self::Io(_) => "cli_error",
        }
    }
}

pub type Result<T> = std::result::Result<T, CliError>;
