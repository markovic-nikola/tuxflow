pub mod actions;
pub mod bindings;
pub mod settings;

pub mod backend;
mod font;
mod terminal;
mod theme;
mod view;

pub use alacritty_terminal::event::Event as AlacrittyEvent;
pub use alacritty_terminal::index::Direction as SearchDirection;
pub use alacritty_terminal::index::Point as AlacrittyPoint;
pub use alacritty_terminal::selection::SelectionType;
pub use alacritty_terminal::term::Osc52;
pub use alacritty_terminal::term::TermMode;
pub use backend::Command as BackendCommand;
pub use backend::{LinkAction, MouseButton};
pub use terminal::{Command, Event, PasteYield, Terminal};
pub use theme::{ColorPalette, Theme};
pub use view::{FocusMark, FocusMarkStyle, TerminalView};
