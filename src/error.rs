//! Error type shared by all RPC handlers.
//! RPC handlers return `Res` (= Result<Value, AppError>). Business-rule denials
//! (e.g. "ไม่มีสิทธิ์") are NOT errors in the Go code: they are returned as
//! `Ok(json!({"status":"error","message":"..."}))`. Only unexpected failures use Err.
use std::fmt;

#[derive(Debug)]
pub struct AppError(pub String);

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for AppError {}

macro_rules! from_err {
    ($($t:ty),*) => { $(impl From<$t> for AppError { fn from(e: $t) -> Self { AppError(e.to_string()) } })* };
}
from_err!(bcrypt::BcryptError, rusqlite::Error, r2d2::Error, serde_json::Error, std::io::Error, String, zip::result::ZipError, anyhow::Error);

impl From<&str> for AppError {
    fn from(e: &str) -> Self { AppError(e.to_string()) }
}

pub type Res = Result<serde_json::Value, AppError>;
pub type R<T> = Result<T, AppError>;
