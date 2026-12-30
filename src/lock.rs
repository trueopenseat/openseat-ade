//! The locks of a session. They are taken in one order, so that no two
//! threads can wait for each other.

use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::{Mutex, MutexGuard};

/// From the first to the last. Whoever holds one takes only later ones.
#[derive(Clone, Copy)]
pub enum Level {
    /// One page connects, leaves or is heard at a time. Only for `app.rs`.
    Turn,
    /// The state of a module.
    Module,
    Core,
    /// The queue to the page.
    Page,
}

thread_local! {
    /// One bit for each level that this thread holds.
    static HELD: Cell<u8> = const { Cell::new(0) };
}

pub struct Lock<T> {
    level: Level,
    inner: Mutex<T>,
}

impl<T> Lock<T> {
    pub fn new(level: Level, value: T) -> Self {
        Lock {
            level,
            inner: Mutex::new(value),
        }
    }

    /// While developing, a wrong order is an error with a line number and not
    /// a program that stands still.
    #[track_caller]
    pub fn lock(&self) -> Held<'_, T> {
        let bit = 1 << self.level as u8;
        let held = HELD.get();
        debug_assert!(held < bit, "a lock is taken twice or out of order");
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        HELD.set(held | bit);
        Held { bit, guard }
    }
}

pub struct Held<'a, T> {
    bit: u8,
    guard: MutexGuard<'a, T>,
}

impl<T> Drop for Held<'_, T> {
    fn drop(&mut self) {
        HELD.set(HELD.get() & !self.bit);
    }
}

impl<T> Deref for Held<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for Held<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_can_be_used_again() {
        let (module, core) = (Lock::new(Level::Module, 1), Lock::new(Level::Core, 2));
        for _ in 0..2 {
            let first = module.lock();
            let second = core.lock();
            // Not in the order of their making.
            drop(first);
            drop(second);
        }
    }

    #[test]
    #[should_panic(expected = "out of order")]
    fn a_wrong_order_is_an_error() {
        let (module, core) = (Lock::new(Level::Module, 1), Lock::new(Level::Core, 2));
        let _core = core.lock();
        module.lock();
    }

    #[test]
    #[should_panic(expected = "twice")]
    fn twice_is_an_error() {
        let core = Lock::new(Level::Core, 2);
        let _core = core.lock();
        core.lock();
    }
}
