//! Windows: SendInput.

use crate::{Backend, InputError, InputInjector};

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    Err(InputError::Unsupported(Backend::SendInput))
}
