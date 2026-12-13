//! 单元测试桩实现：plugin-api 服务 trait 的全桩版本与 HostApi / PluginHandle 构造器。
//!
//! 仅在 `#[cfg(test)]` 下编译，不进入发布产物；桩返回合理默认值（空 / Ok / false）。

pub mod helpers;
pub mod stubs;

pub use helpers::*;
pub use stubs::*;
