//! Phase timings for `terser/examples/bench.rs` and `TERSER_PROF`.
//!
//! Off unless [`enable`] is called or `TERSER_PROF` is set (read once per thread). Off, a
//! [`time`] call is one thread-local read. On, each named phase accumulates its wall time and
//! call count until [`take`].

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

thread_local! {
    static ON: Cell<Option<bool>> = const { Cell::new(None) };
    static TIMES: RefCell<Vec<(&'static str, Duration, u64)>> = const { RefCell::new(Vec::new()) };
}

/// Turn the timer on or off for this thread.
pub fn enable(on: bool) {
    ON.with(|c| c.set(Some(on)));
}

/// Whether phases are being timed.
pub fn enabled() -> bool {
    ON.with(|c| match c.get() {
        Some(on) => on,
        None => {
            let on = std::env::var_os("TERSER_PROF").is_some_and(|v| !v.is_empty() && v != "0");
            c.set(Some(on));
            on
        }
    })
}

/// Run `f`, adding its wall time to the phase `name` when timing is on.
pub fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let start = Instant::now();
    let out = f();
    add(name, start.elapsed());
    out
}

/// Add `d` to the phase `name`.
pub fn add(name: &'static str, d: Duration) {
    TIMES.with(|t| {
        let mut t = t.borrow_mut();
        match t.iter_mut().find(|(n, _, _)| *n == name) {
            Some(e) => {
                e.1 += d;
                e.2 += 1;
            }
            None => t.push((name, d, 1)),
        }
    });
}

/// The phases timed since the last call, in first-seen order: (name, total, calls).
pub fn take() -> Vec<(&'static str, Duration, u64)> {
    TIMES.with(|t| std::mem::take(&mut *t.borrow_mut()))
}
