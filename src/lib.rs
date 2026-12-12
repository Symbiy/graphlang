//! GEPACS: Graphical Engine for Physical and Computational Simulations, a Desmos-inspired graphing programming language.
pub mod ast;
pub mod builtins;
pub mod editor;
pub mod fast;
pub mod input;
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
    #[allow(clippy::too_many_arguments)]
    pub fn wave_init(_: usize, _: usize, _: &[f64], _: &[f64], _: &[f64], _: &[f64], _: f64, _: f64) -> Result<bool, String> {
        Ok(false)
    }
    pub fn wave_step(_: usize) -> Result<(), String> {
        Err("no GPU".into())
    }
    pub fn wave_get() -> Result<(Vec<f32>, Vec<f32>), String> {
        Err("no GPU".into())
    }
    pub fn wave_density() -> Result<(Vec<f64>, usize, usize, f64), String> {
        Err("no GPU".into())
    }
}
