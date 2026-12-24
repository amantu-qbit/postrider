//! Whole ways through the engine, with GnuPG and OpenSSL as the other side where they have a say.

mod certificates;
mod deciding;
mod exchanging;
mod interrupted;
mod large;
mod looking_up;
mod managing;
mod many;
mod opening;
mod protecting;
mod transferring;
mod whose;
mod world;

/// Runs them.
use crate::testing::programs;
