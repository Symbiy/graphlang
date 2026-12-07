//! GraphLang: a Desmos-inspired graphing programming language.
pub mod ast;
pub mod builtins;
pub mod editor;
pub mod fast;
pub mod font;
pub mod interp;
pub mod lexer;
pub mod pack;
pub mod parser;
pub mod render;
pub mod scene;
#[cfg(unix)]
pub mod x11;
#[cfg(unix)]
pub mod gui;
#[cfg(unix)]
pub mod gpu;
#[cfg(not(unix))]
pub mod gpu {
    use crate::{fast::Program, render::Map};
    pub fn global() -> bool {
        false
    }
    pub fn set_global(_: bool) {}
    pub fn eval_grid(_: &Program, _: &Map, _: usize, _: usize, _: (f64, f64), _: (f64, f64)) -> Option<Vec<f32>> {
        None
    }
    pub fn info() -> String {
        "unavailable: not supported on this platform".into()
    }
}
