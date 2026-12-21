//! 通用小工具：ISO 时间、UUID、sha256、日志宏、随机数。

use sha2::{Digest, Sha256};

/// JS `new Date().toISOString()`：`2026-12-21T15:04:05.678Z`（毫秒恒 3 位）。
pub fn iso_now() -> String {
    iso_from_millis(chrono::Utc::now().timestamp_millis())
}

pub fn iso_from_millis(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    chrono::DateTime::from_timestamp(secs, (millis as u32) * 1_000_000)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

pub fn iso_to_millis(iso: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub fn uuid_v4() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// 随机 64 字节 hex（JWT 密钥生成）。
pub fn random_hex_64() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 64];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Node `crypto.randomBytes(n).toString('base64url')`。
pub fn random_base64url(n: usize) -> String {
    use base64::Engine;
    use rand::RngCore;
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// stdout 日志（管道场景必须显式 flush，e2e runner 依赖逐行读取启动日志）。
pub fn log_stdout(line: &str) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{}", line);
    let _ = lock.flush();
}

pub fn log_stderr(line: &str) {
    use std::io::Write;
    let stderr = std::io::stderr();
    let mut lock = stderr.lock();
    let _ = writeln!(lock, "{}", line);
    let _ = lock.flush();
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::utils::log_stdout(&format!($($arg)*))
    };
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::utils::log_stderr(&format!($($arg)*))
    };
}

/// console.warn 对等（stderr）。
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::utils::log_stderr(&format!($($arg)*))
    };
}

/// JS `Math.random()` 等价（调用方自行处理比较逻辑）。
pub fn rand_f64() -> f64 {
    use rand::Rng;
    rand::thread_rng().gen::<f64>()
}

pub fn rand_range(len: usize) -> usize {
    if len == 0 { return 0; }
    use rand::Rng;
    rand::thread_rng().gen_range(0..len)
}

/// JS Number 语义修正：serde_json 的 f64 整数值序列化为 "65.0"，
/// 而 JS JSON.stringify(65) 输出 "65"。递归把整值 f64 归一为整数。
pub fn normalize_json_numbers(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                    return serde_json::Value::Number(serde_json::Number::from(f as i64));
                }
            }
            serde_json::Value::Number(n)
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(arr.into_iter().map(normalize_json_numbers).collect()),
        serde_json::Value::Object(obj) => {
            serde_json::Value::Object(obj.into_iter().map(|(k, v)| (k, normalize_json_numbers(v))).collect())
        }
        other => other,
    }
}
