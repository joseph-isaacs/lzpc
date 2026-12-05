// SPDX-License-Identifier: Apache-2.0

//! Error and result types for the `lzpc` file format crate.

use core::fmt;
use std::io;

/// Result alias using [`Error`].
pub type Result<T> = core::result::Result<T, Error>;

/// Error returned by `.lzpc` framing, streaming, and CLI operations.
#[derive(Debug)]
pub enum Error {
    /// Underlying I/O error.
    Io(io::Error),
    /// Underlying `lz` codec error.
    Codec(lz::Error),
    /// Malformed or unsupported `.lzpc` container framing.
    Format(String),
}

impl Error {
    /// Creates a framing/validation error.
    #[must_use]
    pub fn format(msg: impl Into<String>) -> Self {
        Self::Format(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Codec(e) => write!(f, "codec error: {e}"),
            Self::Format(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Codec(e) => Some(e),
            Self::Format(_) => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<lz::Error> for Error {
    fn from(err: lz::Error) -> Self {
        Self::Codec(err)
    }
}
