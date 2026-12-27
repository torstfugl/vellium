// SPDX-License-Identifier: MIT

use std::{cell::RefCell, fmt::Display, panic::AssertUnwindSafe};

use vellium_host::embedded::WindowClosed;
use vellium_net::ExchangeError;

/// What every call returns. [`abi::vellium_last_error`](crate::abi::vellium_last_error)
/// has the details.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Ok = 0,
    InvalidArgument = 1,
    /// The window has not opened yet, or has closed. For an exchange: nobody
    /// waits for the answer any more.
    NotOpen = 2,
    Failed = 3,
    /// Vellium hit a bug. The window is unusable.
    Panic = 4,
}

#[derive(Debug)]
pub(crate) struct Error {
    status: Status,
    message: String,
}

impl Error {
    pub(crate) fn argument(message: impl Display) -> Self {
        Self {
            status: Status::InvalidArgument,
            message: message.to_string(),
        }
    }

    pub(crate) fn failed(message: impl Display) -> Self {
        Self {
            status: Status::Failed,
            message: message.to_string(),
        }
    }
}

impl From<ExchangeError> for Error {
    fn from(error: ExchangeError) -> Self {
        match error {
            ExchangeError::Closed => Self {
                status: Status::NotOpen,
                message: "the request is over".into(),
            },
            ExchangeError::Invalid => Self::argument("the answer is not valid HTTP"),
        }
    }
}

impl From<WindowClosed> for Error {
    fn from(_: WindowClosed) -> Self {
        Self {
            status: Status::NotOpen,
            message: "the window is not open".into(),
        }
    }
}

thread_local! {
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Runs a call, keeps its error for this thread, and stops a panic here.
pub(crate) fn guard(call: impl FnOnce() -> Result<(), Error>) -> Status {
    let error = match std::panic::catch_unwind(AssertUnwindSafe(call)) {
        Ok(Ok(())) => return Status::Ok,
        Ok(Err(error)) => error,
        Err(panic) => {
            let text = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("unknown panic");
            Error {
                status: Status::Panic,
                message: format!("internal error: {text}"),
            }
        }
    };
    LAST.set(error.message);
    error.status
}

pub(crate) fn last() -> String {
    LAST.with_borrow(String::clone)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_a_status_with_its_message() {
        assert_eq!(guard(|| panic!("no {}", "display")), Status::Panic);
        assert_eq!(last(), "internal error: no display");
        assert_eq!(
            guard(|| Err(Error::argument("bad url"))),
            Status::InvalidArgument
        );
        assert_eq!(last(), "bad url");
        assert_eq!(guard(|| Ok(())), Status::Ok);
    }
}
