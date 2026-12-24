//! The finished program, driven from outside. See `harness` for how, and for how to test another build.
#![cfg(target_os = "linux")]

mod harness;

/// The program's own code for the keychain, to try it without the engine.
#[path = "../src/keychain/mod.rs"]
mod kept;
#[path = "../src/testing.rs"]
mod testing;

/// What `kept` expects of the program.
const NAME: &str = "Postrider";

mod files;
mod keychain;
mod leaving;
mod letters;
mod mail;
mod measure;
mod menus;
mod notifications;
mod privacy;
mod security;
mod start;
mod window;
