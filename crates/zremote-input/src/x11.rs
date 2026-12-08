//! X11: XTEST fake input.

use crate::{Backend, InputError, InputInjector};

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    Err(InputError::Unsupported(Backend::XTest))
}
