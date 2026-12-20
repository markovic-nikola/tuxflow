// keybindings here is only the serde/persistence half; the gdk runtime
// representation lives with the GTK app.
pub mod keybindings;
pub mod loader;
pub mod palette;
pub mod settings;
pub mod ssh;
pub mod state;

// The data model lives in its own crate (tuxflow-model) so the host binary
// can be built from it alone; these paths are where the rest of core and
// the app have always found it.
pub use tuxflow_model::config::{persist, projects, schedule, schema};
