//! Plugins people add: Lua scripts with GPU shaders and .slint cards, behind core's Plugin trait. See docs/development/writing-plugins.md.
//!
//! The boundary is runtime-neutral (guest.rs): a runtime implements Guest, sees plain JSON both ways and reaches the host only through
//! PluginContext::call. Lua (lua.rs) is the one runtime today; docs/development/plugin-wasm.md shows a WASM one fitting the same boundary.

pub mod admin;
pub mod guest;
pub mod i18n;
pub mod load;
pub mod lua;
pub mod lua_pattern;
pub mod lua_table;
pub mod manifest;
pub mod package;
pub mod switches;
pub mod testing;
pub mod text;
pub mod texts;
pub mod updater;
pub mod updates;

pub use guest::{call_host, Guest, GuestPlugin, HostCalls, PluginContext, HOST_API};
pub use manifest::{OLDEST_PLUGIN_API, PLUGIN_API};
pub use load::{load, LuaPlugin};
pub use lua::LuaGuest;
pub use package::{Installed, PluginFolder};
