//! The brain of the Swooplet app, the same on Mac, Windows and Linux.
//! It writes the prompts exactly as in training, reads the model's answers and tells the host what to do.
//! Nothing in this crate touches the screen by itself, so all of it can be tested without a computer to control.
pub mod apps;
pub mod plan;
pub mod intent;
pub mod judge;
pub mod bird;
pub mod context;
pub mod coordinator;
pub mod dialog;
pub mod drag;
pub mod decide;
pub mod ears;
pub mod flow;
pub mod grid;
pub mod guard;
pub mod ink;
pub mod memory;
pub mod menus;
pub mod mind;
pub mod net;
pub mod perception;
pub mod planner;
pub mod policy;
pub mod progress;
pub mod real_bench;
pub mod run;
pub mod sums;
pub mod update;
pub mod view;
pub mod web;
pub mod words;
