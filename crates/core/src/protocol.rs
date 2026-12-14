use crate::domain::Warning;
use crate::error::Error;
use serde::Serialize;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
pub struct OkEnvelope<T: Serialize> {
    pub protocol: u32,
    pub ok: bool,
    pub data: T,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Serialize)]
pub struct ErrEnvelope {
    pub protocol: u32,
    pub ok: bool,
    pub error: ErrBody,
}

#[derive(Debug, Serialize)]
pub struct ErrBody {
    pub code: String,
    pub message: String,
}

pub fn ok<T: Serialize>(data: T, warnings: Vec<Warning>) -> OkEnvelope<T> {
    OkEnvelope {
        protocol: PROTOCOL_VERSION,
        ok: true,
        data,
        warnings,
    }
}

pub fn err(error: &Error) -> ErrEnvelope {
    ErrEnvelope {
        protocol: PROTOCOL_VERSION,
        ok: false,
        error: ErrBody {
            code: error.code().to_string(),
            message: error.to_string(),
        },
    }
}
