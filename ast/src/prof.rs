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

thread_local! {
    /// The open exclusive sections, innermost last, and when the innermost one last resumed.
    static EXCL: RefCell<(Vec<&'static str>, Option<Instant>)> = const { RefCell::new((Vec::new(), None)) };
}

/// An open exclusive section (see [`excl`]).
pub struct Excl(bool);

/// Open the exclusive section `name` until the guard drops: its time is charged to `name`
/// and not to the section it is nested in, so recursive and nested sections add up to the
/// wall time of the outermost one. One thread-local read when timing is off.
#[inline]
pub fn excl(name: &'static str) -> Excl {
    if !enabled() {
        return Excl(false);
    }
    excl_switch(Some(name));
    Excl(true)
}

fn excl_switch(push: Option<&'static str>) {
    let now = Instant::now();
    let charge = EXCL.with(|e| {
        let mut e = e.borrow_mut();
        let charge = match (e.0.last().copied(), e.1) {
            (Some(top), Some(since)) => Some((top, now - since)),
            _ => None,
        };
        match push {
            Some(name) => e.0.push(name),
            None => {
                e.0.pop();
            }
        }
        e.1 = Some(now);
        charge
    });
    if let Some((name, d)) = charge {
        add(name, d);
    }
}

impl Drop for Excl {
    fn drop(&mut self) {
        if self.0 {
            excl_switch(None);
        }
    }
}
