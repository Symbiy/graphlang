//! GraphLang: a Desmos-inspired graphing programming language.
pub mod ast;
pub mod builtins;
pub mod fast;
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
