use gpui::App;

mod column;
mod data_table;
mod delegate;
mod loading;
mod state;

pub use column::*;
pub use data_table::*;
pub use delegate::*;
pub use state::*;

pub(crate) fn init(cx: &mut App) {
    data_table::init(cx);
}
