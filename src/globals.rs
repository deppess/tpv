use crate::config::Config;
use crossterm::terminal::WindowSize;
use std::sync::{
    atomic::{AtomicBool, AtomicU32},
    mpsc::Receiver,
    Mutex, OnceLock, RwLock,
};

pub const HELP_MSG: &str = r#"tpv: PDF viewer for the kitty graphics protocol

Usage: tpv <file>

Global options:
-h, --help          Print this usage information.
-v, --version       Print the current version.
"#;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CONFIG_FILENAME: &str = "tpv";
pub const DEFAULT_CONFIG: &str = r#"# tpv settings. Colors are in theme.toml next to this file.
# These are the defaults: a setting or key left out keeps its default, so this file
# only needs what you change.

[viewer]
# How far one step of j, k, the arrows or the mouse wheel moves
scroll_step = 20
# How much + and - zoom, in percent of the page width
zoom_step = 10
# Pages are drawn at the screen's own resolution, times this. 1 is as sharp as
# the screen; less is faster and lighter
resolution = 1
# Space between pages
page_gap = 4
# Turn the mouse wheel's direction around
invert_wheel = false
# Show where a hovered link points in the status bar
link_hints = true
# Open every file where you left it
remember_position = true
# Cover clearly marked answers to practice problems
hide_answers = true

# Keys, as "key" = "Action", added to the defaults; "key" = "" unbinds a default.
# The actions are listed in the README.
[bindings]
"a" = "RevealAnswer"
"Ctrl+r" = "ToggleInverse"
"C" = "CenterViewer"
"h" = "MoveLeft"
"j" = "MoveDown"
"k" = "MoveUp"
"l" = "MoveRight"
"Up" = "MoveUp"
"Left" = "MoveLeft"
"Right" = "MoveRight"
"Down" = "MoveDown"
"Plus" = "ZoomIn"
"-" = "ZoomOut"
"g g" = "JumpFirstPage"
"G" = "JumpLastPage"
"PageUp" = "PrevPage"
"PageDown" = "NextPage"
"Ctrl+b" = "PrevPage"
"Ctrl+f" = "NextPage"
"Ctrl+d" = "HalfPageDown"
"Ctrl+u" = "HalfPageUp"
"=" = "FitWidth"
"z" = "FitPage"
"q" = "Quit"
"Q" = "Quit"
"?" = "ShowHelp"
":" = "CommandLine"
"/" = "Search"
"n" = "NextMatch"
"N" = "PrevMatch"
"Backspace" = "ClearSearch"
"Esc" = "ClearSearch"
"o" = "ShowOutline"
"Tab" = "ShowOutline"
"J" = "NextPage"
"K" = "PrevPage"
"#;

/* Set once at start and read from every thread */
pub static CONFIG: OnceLock<Config> = OnceLock::new();
/* What kitty answers to image commands: the text after `;`, such as `OK` */
pub static RECEIVER_GR: OnceLock<Mutex<Receiver<String>>> = OnceLock::new();
pub static TERMINAL_SIZE: OnceLock<RwLock<WindowSize>> = OnceLock::new();
/* The scale pages are wanted at now, as f32 bits: the renderer skips requests for
 * another, which a newer zoom has replaced */
pub static RENDER_SCALE: AtomicU32 = AtomicU32::new(0);
pub static SOFTWARE_ID: OnceLock<String> = OnceLock::new();
pub static RUNNING: AtomicBool = AtomicBool::new(true);
