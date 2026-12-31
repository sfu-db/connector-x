//! Handle a driver that fails to close a cursor or connection.
use std::{
    ops::{Deref, DerefMut},
    panic::{catch_unwind, AssertUnwindSafe},
};

/// Drops a connection or cursor without a panic.
///
/// `odbc_api` panics if a driver cannot close them, for example because the server is gone. That
/// would replace the error that the read is about to return.
pub(super) struct Quiet<T>(Option<T>);

impl<T> Quiet<T> {
    pub fn new(value: T) -> Self {
        Self(Some(value))
    }

    pub fn into_inner(mut self) -> T {
        self.0.take().expect("only taken here and in drop")
    }
}

impl<T> Deref for Quiet<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().expect("only taken when consumed")
    }
}

impl<T> DerefMut for Quiet<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_mut().expect("only taken when consumed")
    }
}

impl<T> Drop for Quiet<T> {
    fn drop(&mut self) {
        let value = self.0.take();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(value)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failing_to_close_does_not_panic() {
        struct Broken;
        impl Drop for Broken {
            fn drop(&mut self) {
                panic!("cannot close");
            }
        }
        drop(Quiet::new(Broken));
    }
}
