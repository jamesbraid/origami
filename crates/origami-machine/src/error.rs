//! Errors a caller acts on without reading their words: the library sets the kind
//! where it raises the error, and an app's fix follows from it.

/// What a caller can do about an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A firmware image is neither given nor obtainable.
    MissingFirmware,
    /// The machine is running, starting, stopping or being edited.
    Busy,
    /// What was asked for is not there.
    NotFound,
    /// The machine was made by an older Origami and needs upgrading once.
    NeedsUpgrade,
    /// The machine's graphics boards do not fit its topology.
    Graphics,
}

/// An error with its kind. Boxed into [`crate::Error`], where `downcast_ref` finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kinded {
    pub kind: Kind,
    message: String,
}

impl Kinded {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The kind of `error` if the library set one.
    pub fn kind_of(error: &(dyn std::error::Error + 'static)) -> Option<Kind> {
        error.downcast_ref::<Self>().map(|k| k.kind)
    }
}

impl std::fmt::Display for Kinded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Kinded {}
