//! Input injection behind one trait, plus OS-neutral helpers.

mod held;

pub use held::Held;
use zremote_proto::InputEvent;

#[derive(Debug, thiserror::Error)]
pub enum InputError {
    #[error("input backend is not implemented yet")]
    Unsupported,
    #[error("user denied input permission")]
    PermissionDenied,
    #[error("{0}")]
    Other(String),
}

/// Applies input events to the local machine.
///
/// Implementations receive events after [`Held`] filtering, so they never see
/// [`InputEvent::ReleaseAll`]: it is expanded into individual releases first.
pub trait InputInjector: Send {
    /// Screen size the injector maps `NormPos` onto. Updated on resolution change.
    fn set_screen_size(&mut self, width: u32, height: u32);

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError>;
}

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    Err(InputError::Unsupported)
}
