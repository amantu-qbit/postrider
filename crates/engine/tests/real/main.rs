//! The finished engine, used as the interface uses it, against real servers: Dovecot, Postfix and
//! Stalwart of the testbed (`testbed/README.md`), and a few small ones made here for what those do not do.
//! Without the testbed these tests say so and do nothing.

mod adding;
mod arriving;
mod browser;
mod calendars;
mod certificates;
mod changing;
mod desk;
mod filtering;
mod interrupted;
mod killed;
mod lines;
mod mailboxes;
mod measuring;
mod reading;
mod sealed;
mod sending;
mod service;
mod struck;
mod tiny;
mod weighing;
mod writing;
