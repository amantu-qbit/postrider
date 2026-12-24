//! What concerns all of writing.

mod interrupted;
#[cfg(target_os = "linux")]
mod measured;
mod random;
mod sent;
