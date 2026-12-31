//! SysEnv Editor application library: backend, state, apply orchestration and
//! the GTK4/libadwaita user interface.

pub mod app;
pub mod apply;
pub mod backend;
pub mod state;
pub mod ui;

pub use app::{run, RunOptions, APP_ID, REPOSITORY_URL};
