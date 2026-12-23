//! tcn 翻译网关的核心库。
//!
//! 一个翻译核心 + 七个插件。核心只做翻译,译文永不进入模型上下文。
//! 这一层只有纯函数和领域类型,不做 I/O —— 能测的东西都在这儿,方便对照 Python 参照实现逐条验证。

pub mod cache;
pub mod config;
pub mod engine;
pub mod guard;
pub mod http;
pub mod manifest;
pub mod mask;
pub mod mcp;
pub mod plugins;
pub mod policy;
pub mod records;
pub mod registry;
pub mod router;
pub mod scripts;
pub mod semver;

pub use cache::{Cache, PIPELINE_VERSION, cache_key, cache_key_for_mode, cache_key_for_version};
pub use mask::{mask, should_skip, unmask};
pub use policy::{Policy, SkipReason, should_translate};
