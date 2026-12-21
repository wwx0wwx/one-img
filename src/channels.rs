//! 通知通道注册表（webhook / telegram / email / serverchan）。
//! M1 阶段为占位骨架，M8 完整实现。

use serde_json::Value;

use crate::state::AppState;

pub fn dispatch(state: &AppState, config: &Value, method: &str, payload: Value) {
    let _ = (state, config, method, payload);
    // M8：按 config.method 分发到通道，通道内部吞错返回 {success, error}
}
