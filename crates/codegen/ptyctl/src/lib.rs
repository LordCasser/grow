//! ptyctl — In-process headless PTY controller built on alacritty_terminal.
//!
//! Provides programmatic control of terminal sessions: spawn processes
//! in a PTY, send keystrokes, and read screen content as text/styled/HTML.

pub mod keys;
pub mod pty;
pub mod session;
pub mod styled;
pub mod term;
pub mod wait;
