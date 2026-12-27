//! Values that do not count in comparisons.

use std::ops::Deref;

/// A value that `==` ignores: two of them are always equal. For what a comparable type carries
/// along that says nothing about it, such as the ids of the builder it was made with, which differ
/// between two builds of the same circuit.
#[derive(Debug, Clone, Default)]
pub(crate) struct Uncompared<T>(pub(crate) T);

impl<T> PartialEq for Uncompared<T> {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl<T> Eq for Uncompared<T> {}

impl<T> Deref for Uncompared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}
