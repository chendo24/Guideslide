//! GuideSlide shared cross-platform Rust core library (`guideslide_core`).
//!
//! Compiled as an `rlib` for the Windows desktop binary (`guideslide`) and as a
//! static library (`libguideslide_core.a`) linked directly by the native SwiftUI
//! macOS Apple Silicon app (`macos/`).

pub mod ai;
pub mod brand_import;
pub mod export;
pub mod ffi;
pub mod i18n;
pub mod library;
pub mod local_llm;
pub mod local_ocr;
pub mod manual_bundle;
pub mod model;
pub mod render;
pub mod sample;
pub mod settings_bundle;
pub mod updater;
