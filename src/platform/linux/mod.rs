//! Ubuntu/Linux 平台地基。系统 C 库全部运行时 dlopen，不增加 Cargo 依赖。

pub mod app;
pub mod atspi;
pub mod cli;
pub mod dl;
pub mod doctor;
pub mod fs;
pub mod http;
pub mod paths;
pub mod png;
pub mod screen;
pub mod send;
pub mod status;
pub mod sys;
pub mod time;
pub mod x11;
