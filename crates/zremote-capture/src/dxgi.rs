//! Windows: DXGI Desktop Duplication.

use crate::{CaptureError, Capturer};

pub fn open() -> Result<Box<dyn Capturer>, CaptureError> {
    Err(CaptureError::Unsupported(crate::Backend::Dxgi))
}
