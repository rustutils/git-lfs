//! Response values that are kept when they don't parse.
//!
//! A server can send a value that isn't what the spec asks for, such as an
//! OID that isn't 64 hex characters. Failing the whole response for it
//! would lose the other objects, so the field is a `Result` instead: the
//! parsed value, or an [`Unparsed`] with what the server sent. This module
//! is the field's `#[serde(with)]`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serializer};

/// A string in a response that didn't parse as a `T`.
///
/// As an error, its source is the parse error.
pub struct Unparsed<T: FromStr> {
    /// What the server sent.
    pub raw: String,
    /// Why it didn't parse.
    pub error: T::Err,
}

impl<T: FromStr> Unparsed<T> {
    /// Parse `raw`, keeping it if it isn't a `T`.
    pub fn parse(raw: String) -> Result<T, Self> {
        match raw.parse() {
            Ok(value) => Ok(value),
            Err(error) => Err(Self { raw, error }),
        }
    }
}

impl<T: FromStr<Err: fmt::Debug>> fmt::Debug for Unparsed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unparsed")
            .field("raw", &self.raw)
            .field("error", &self.error)
            .finish()
    }
}

impl<T: FromStr<Err: Clone>> Clone for Unparsed<T> {
    fn clone(&self) -> Self {
        Self {
            raw: self.raw.clone(),
            error: self.error.clone(),
        }
    }
}

impl<T: FromStr<Err: PartialEq>> PartialEq for Unparsed<T> {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw && self.error == other.error
    }
}

impl<T: FromStr<Err: Eq>> Eq for Unparsed<T> {}

impl<T: FromStr> fmt::Display for Unparsed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid value {:?}", self.raw)
    }
}

impl<T: FromStr<Err: std::error::Error + 'static>> std::error::Error for Unparsed<T> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

pub(crate) fn serialize<T, S>(value: &Result<T, Unparsed<T>>, s: S) -> Result<S::Ok, S::Error>
where
    T: FromStr + fmt::Display,
    S: Serializer,
{
    match value {
        Ok(value) => s.collect_str(value),
        Err(unparsed) => s.serialize_str(&unparsed.raw),
    }
}

pub(crate) fn deserialize<'de, T, D>(d: D) -> Result<Result<T, Unparsed<T>>, D::Error>
where
    T: FromStr,
    D: Deserializer<'de>,
{
    String::deserialize(d).map(Unparsed::parse)
}
