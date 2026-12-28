//! State a parallel phase reads without a copy: many Luau VMs hold one
//! `Lent` value at once (runtime/actor_snapshot.rs), and a serial phase,
//! which holds it alone, changes it in place.
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// A shared value that copies itself when written while others hold it.
#[derive(Default, Debug)]
pub struct Lent<T>(Arc<T>);

impl<T> Lent<T> {
    /// A witness to the exact current contents. A write detaches the
    /// current allocation even if no other strong references remain.
    pub(crate) fn witness(&self) -> std::sync::Weak<T> {
        Arc::downgrade(&self.0)
    }
}

impl<T> Clone for Lent<T> {
    fn clone(&self) -> Self {
        Lent(self.0.clone())
    }
}

impl<T> Deref for Lent<T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Lent<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

impl<T> From<T> for Lent<T> {
    fn from(value: T) -> Self {
        Lent(Arc::new(value))
    }
}
