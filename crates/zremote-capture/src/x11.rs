//! X11: MIT-SHM GetImage + DAMAGE.

use crate::{CaptureError, Capturer};

pub fn open() -> Result<Box<dyn Capturer>, CaptureError> {
    Err(CaptureError::Unsupported(crate::Backend::X11))
}
