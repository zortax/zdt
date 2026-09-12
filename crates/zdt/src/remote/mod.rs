//! Machines reached over ssh, and the connections to them.
//!
//! A session on another machine works through a [`zdt_host::Machine`] whose calls cross one
//! connection to a daemon there. This is where those connections are made, kept, and made again
//! when they drop: [`hosts::Hosts`] is the registry, one [`hosts::Link`] per machine.

pub mod hosts;

pub use crate::remote::hosts::{Hosts, Link, LinkState, Step};
