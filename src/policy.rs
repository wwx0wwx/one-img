//! uploadPolicy 单一事实源（server/utils/uploadPolicy.js 对等）。

use serde_json::{json, Value};

use crate::db::Db;
use crate::error::ApiError;
use crate::formats;
use crate::utils::{iso_now, normalize_json_numbers, uuid_v4};

pub const URL_IMPORT_PER_MIN: u64 = 10;
pub const LOGIN_PER_MIN: u64 = 5;

pub fn default_content_safety_config() -> Value {
    json!({
        "enabled": false,
        "provider": "nsfwdet",
        "autoBlacklistIp": false,
        "providers": {
            "nsfwdet": { "name": "NSFW Detector", "apiUrl": "https://nsfwdet.com/api/v1/detect-nsfw", "apiKey": "", "threshold": 0.5 },
            "nsfw_detector": { "name": "nsfw_detector", "apiUrl": "", "apiKey": "", "threshold": 0.8 }
        }
    })
}

pub fn default_upload_policy() -> Value {
    json!({
        "allowAnonymousUpload": false,
        "allowedExtensions": formats::ALL_MEDIA_FORMATS,
        "sizeLimits": { "anonymous": 10 * 1024 * 1024, "user": 50 * 1024 * 1024, "admin": 100 * 1024 * 1024 },
        "defaultUserVisibility": "private",
        "processing": { "enableCompression": false, "quality": 80, "convertTo": "none" },
        "limits": {
            "anonymousPerMin": 10,
            "authenticatedPerMin": 60,
            "urlImportPerMin": URL_IMPORT_PER_MIN,
            "loginPerMin": LOGIN_PER_MIN
        },
        "allowConcurrent": false,
        "contentSafety": default_content_safety_config(),
    })
}

// ---- processing 双向映射 ----

pub fn processing_to_flat(processing: &Value) -> Value {
    let quality = processing.get("quality").and_then(|v| v.as_f64());
    normalize_json_numbers(json!({
        "enableCompression": processing.get("enableCompression").map(|v| v == &Value::Bool(true)).unwrap_or(false),
        "compressionQuality": if quality.unwrap_or(0.0) > 0.0 { quality } else { Some(80.0) }.unwrap(),
        "convertToWebp": processing.get("convertTo").and_then(|v| v.as_str()) == Some("webp"),
        "convertToPng": processing.get("convertTo").and_then(|v| v.as_str()) == Some("png"),
    }))
}

pub fn flat_to_processing(flat: &Value) -> Value {
    let quality = flat.get("compressionQuality").and_then(|v| v.as_f64());
    let convert = match (
        flat.get("convertToPng").and_then(|v| v.as_bool()),
        flat.get("convertToWebp").and_then(|v| v.as_bool()),
    ) {
        (Some(true), _) => "png",
        (_, Some(true)) => "webp",
        _ => "none",
    };
    normalize_json_numbers(json!({
        "enableCompression": flat.get("enableCompression").map(|v| v == &Value::Bool(true)).unwrap_or(false),
        "quality": if quality.unwrap_or(0.0) > 0.0 { quality } else { Some(80.0) }.unwrap(),
        "convertTo": convert,
    }))
}

/// mergeProcessing（config PUT 的 body 覆盖；convertToPng/convertToWebp 互斥）。
pub fn merge_processing(current: &Value, body: &Value) -> Value {
    let mut flat = processing_to_flat(current);
    if body
        .get("convertToPng")
        .map(|v| v == &Value::Bool(true))
        .unwrap_or(false)
    {
        flat["convertToWebp"] = json!(false);
    }
    if body
        .get("convertToWebp")
        .map(|v| v == &Value::Bool(true))
        .unwrap_or(false)
    {
        flat["convertToPng"] = json!(false);
    }
    // JS：{...flat, ...body} —— body 全字段覆盖 flat（含两个 convertTo 标志）
    if let Some(obj) = body.as_object() {
        for (k, v) in obj {
            flat[k] = v.clone();
        }
    }
    flat_to_processing(&flat)
}

// ---- contentSafety 清洗（providers 白名单 + 客户端 apiKey 剥离）----

pub fn sanitize_content_safety(cs: &Value) -> Value {
    let known = ["nsfwdet", "nsfw_detector"];
    let mut providers = serde_json::Map::new();
    if let Some(obj) = cs.get("providers").and_then(|v| v.as_object()) {
        for key in known {
            if let Some(p) = obj.get(key) {
                if p.is_object() {
                    let mut cleaned = p.clone();
                    if cleaned.is_object() {
                        cleaned["apiKey"] = json!("");
                    }
                    providers.insert(key.to_string(), cleaned);
                }
            }
        }
    }
    let provider = cs.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    json!({
        "enabled": cs.get("enabled").map(|v| v == &Value::Bool(true)).unwrap_or(false),
        "provider": if known.contains(&provider) && !provider.is_empty() { provider } else { "nsfwdet" },
        "autoBlacklistIp": cs.get("autoBlacklistIp").map(|v| v == &Value::Bool(true)).unwrap_or(false),
        "providers": Value::Object(providers),
    })
}

fn normalize_allowed_extensions(value: &Value) -> Vec<String> {
    let all = formats::ALL_MEDIA_FORMATS;
    match value.as_array() {
        Some(arr) if !arr.is_empty() => {
            let all_norm = formats::media_formats_normalized();
            let mut out: Vec<String> = Vec::new();
            for item in arr {
                let s = match item.as_str() {
                    Some(s) => formats::normalize_extension(s),
                    None => continue,
                };
                if !s.is_empty() && !out.contains(&s) {
                    out.push(s);
                }
            }
            let valid: Vec<String> = out
                .into_iter()
                .filter(|s| all.contains(&s.as_str()))
                .collect();
            if !valid.is_empty() {
                valid
            } else {
                all_norm
            }
        }
        _ => formats::media_formats_normalized(),
    }
}

fn positive_round(v: Option<f64>, default: f64) -> f64 {
    match v {
        Some(n) if n > 0.0 => n.round(),
        _ => default,
    }
}

fn positive_round_i64(v: Option<&Value>, default: i64) -> i64 {
    positive_round(v.and_then(|x| x.as_f64()), default as f64) as i64
}

/// normalizePolicy：读取/保存共用清洗。
pub fn normalize_policy(value: &Value) -> Value {
    let d = default_upload_policy();
    let limit = |k: &str| -> u64 {
        let default_v = d["limits"][k].as_f64().unwrap_or(10.0);
        positive_round(
            value
                .get("limits")
                .and_then(|l| l.get(k))
                .and_then(|v| v.as_f64()),
            default_v,
        ) as u64
    };
    let size = |k: &str| -> i64 {
        let default_v = d["sizeLimits"][k].as_f64().unwrap_or(0.0);
        positive_round_i64(
            value.get("sizeLimits").and_then(|l| l.get(k)),
            default_v as i64,
        )
    };
    let processing = value.get("processing").cloned().unwrap_or(json!({}));
    let quality = processing.get("quality").and_then(|v| v.as_f64());
    let convert_to = processing
        .get("convertTo")
        .and_then(|v| v.as_str())
        .unwrap_or("none");
    let revision = value.get("revision").and_then(|v| v.as_str()).unwrap_or("");

    normalize_json_numbers(json!({
        "revision": if revision.is_empty() { "initial".to_string() } else { revision.to_string() },
        "allowAnonymousUpload": value.get("allowAnonymousUpload").map(|v| v == &Value::Bool(true)).unwrap_or(false),
        "allowedExtensions": normalize_allowed_extensions(value.get("allowedExtensions").unwrap_or(&json!([]))),
        "sizeLimits": { "anonymous": size("anonymous"), "user": size("user"), "admin": size("admin") },
        "defaultUserVisibility": if value.get("defaultUserVisibility").and_then(|v| v.as_str()) == Some("public") { "public" } else { "private" },
        "processing": {
            "enableCompression": processing.get("enableCompression").map(|v| v == &Value::Bool(true)).unwrap_or(false),
            "quality": if quality.unwrap_or(0.0) > 0.0 { quality } else { Some(80.0) }.unwrap(),
            "convertTo": if ["none", "webp", "png"].contains(&convert_to) { convert_to } else { "none" },
        },
        "limits": {
            "anonymousPerMin": limit("anonymousPerMin"),
            "authenticatedPerMin": limit("authenticatedPerMin"),
            "urlImportPerMin": limit("urlImportPerMin"),
            "loginPerMin": limit("loginPerMin"),
        },
        "allowConcurrent": value.get("allowConcurrent").map(|v| v == &Value::Bool(true)).unwrap_or(false),
        "contentSafety": match value.get("contentSafety") {
            Some(cs) if !cs.is_null() => sanitize_content_safety(cs),
            _ => default_content_safety_config(),
        },
    }))
}

/// getUploadPolicy：读取 + 清洗 + sizeLimits 钳到 100MB。
pub fn get_upload_policy(db: &Db) -> Value {
    let mut policy = match db.get_setting("uploadPolicy") {
        Some(v) => normalize_policy(&v),
        None => normalize_policy(&default_upload_policy()),
    };
    for key in ["anonymous", "user", "admin"] {
        let clamped = policy["sizeLimits"][key]
            .as_i64()
            .unwrap_or(0)
            .min(100 * 1024 * 1024);
        policy["sizeLimits"][key] = json!(clamped);
    }
    policy
}

pub fn policy_limit_number(policy: &Value, key: &str) -> u64 {
    policy["limits"][key].as_u64().unwrap_or(10).max(1)
}

/// validateProviderConfig（moderation.js）：阈值须为 0-1 数字。
pub fn validate_provider_config(provider_key: &str, config: &Value) -> Result<(), String> {
    if provider_key != "nsfwdet" && provider_key != "nsfw_detector" {
        return Err(format!("不支持的检测服务: {}", provider_key));
    }
    if let Some(t) = config.get("threshold") {
        match t.as_f64() {
            Some(n) if (0.0..=1.0).contains(&n) => {}
            _ => return Err("阈值必须是 0-1 之间的数字".to_string()),
        }
    }
    Ok(())
}

/// saveUploadPolicy：revision 乐观并发 + 校验（严格区分数据库错误 500 与 revision 冲突 409）。
pub fn save_upload_policy(
    db: &Db,
    policy: Value,
    require_revision: bool,
) -> Result<Value, ApiError> {
    let current = db
        .try_get_setting_doc("uploadPolicy")
        .map_err(|_| ApiError::internal("读取上传策略失败"))?;
    let expected = current
        .as_ref()
        .and_then(|(v, _)| v.get("revision"))
        .and_then(|r| r.as_str())
        .unwrap_or("initial")
        .to_string();
    let doc_exists = current.is_some();

    let conflict = || ApiError::conflict("策略已被修改，请刷新后重试");
    let incoming_revision = policy
        .get("revision")
        .and_then(|r| r.as_str())
        .map(|s| s.to_string());

    if doc_exists && require_revision && incoming_revision.is_none() {
        return Err(conflict());
    }
    if let Some(rev) = &incoming_revision {
        if !rev.is_empty() && rev != &expected {
            return Err(conflict());
        }
    }

    // 扩展名列表非空且全部合法
    let exts = policy
        .get("allowedExtensions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if exts.is_empty()
        || exts.iter().any(|e| {
            let s = e.as_str().unwrap_or("");
            !formats::ALL_MEDIA_FORMATS.contains(&formats::normalize_extension(s).as_str())
        })
    {
        return Err(ApiError::bad_request("请至少选择一种有效格式"));
    }

    let merged = {
        let mut p = policy.clone();
        p["revision"] = json!(uuid_v4());
        normalize_policy(&p)
    };

    // contentSafety 启用时校验厂商配置
    let cs = merged["contentSafety"].clone();
    if cs
        .get("enabled")
        .map(|v| v == &Value::Bool(true))
        .unwrap_or(false)
    {
        let provider = cs
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("nsfwdet")
            .to_string();
        let provider_config = cs
            .get("providers")
            .and_then(|p| p.get(&provider))
            .cloned()
            .unwrap_or(json!({}));
        if let Err(e) = validate_provider_config(&provider, &provider_config) {
            return Err(ApiError::bad_request(e));
        }
        if provider == "nsfw_detector" {
            let api_url = cs
                .get("providers")
                .and_then(|p| p.get("nsfw_detector"))
                .and_then(|p| p.get("apiUrl"))
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string();
            if api_url.is_empty() {
                return Err(ApiError::bad_request("请填写自建审核地址"));
            }
        }
    }

    let quality = merged["processing"]["quality"].as_f64().unwrap_or(0.0);
    let sizes_over = ["anonymous", "user", "admin"]
        .iter()
        .any(|k| merged["sizeLimits"][k].as_i64().unwrap_or(0) > 100 * 1024 * 1024);
    if quality > 100.0 || sizes_over {
        return Err(ApiError::bad_request(
            "图片质量不可超过 100，单文件上限不可超过 100MB",
        ));
    }

    if !doc_exists {
        db.insert_setting("uploadPolicy", &merged)
            .map_err(|_| ApiError::internal("保存策略失败"))?;
    } else {
        // 条件更新（value.revision 匹配）；同一互斥锁内读判写，天然原子
        let (current_value, _) = current.unwrap();
        let current_rev = current_value
            .get("revision")
            .and_then(|r| r.as_str())
            .unwrap_or("initial");
        if current_rev != expected {
            return Err(conflict());
        }
        let json_str = serde_json::to_string(&merged).unwrap_or_default();
        let now = iso_now();
        let n = {
            let conn = db.settings.lock().unwrap();
            conn.execute(
                "UPDATE settings SET value = ?1, updatedAt = ?2 WHERE key = 'uploadPolicy' AND json_extract(value, '$.revision') = ?3",
                rusqlite::params![json_str, now, expected],
            )
            .map_err(|e| {
                crate::log_error!("[UploadPolicy] 更新策略写入失败: {}", e);
                ApiError::internal("保存策略失败")
            })?
        };
        if n == 0 {
            return Err(conflict());
        }
    }
    Ok(merged)
}

/// migrateToUploadPolicy（bootstrap）：新键不存在时由默认生成。
pub fn migrate_to_upload_policy(db: &Db) {
    if let Some((v, _)) = db.get_setting_doc("uploadPolicy") {
        if v.get("revision").is_some() || v.is_object() {
            return;
        }
    }
    let merged = normalize_policy(&default_upload_policy());
    if let Err(e) = save_upload_policy(db, merged.clone(), false) {
        crate::log_error!("[UploadPolicy] 生成统一上传策略失败: {}", e);
        return;
    }
    crate::log_info!("[UploadPolicy] 已生成统一上传策略（v1.x 旧配置已合并，可用 scripts/purge-legacy-keys.mjs 出清）");
}

/// 深合并 contentSafety.providers（upload-policy PUT 语义）。
pub fn merge_policy_for_put(db: &Db, body: &Value) -> Result<Value, ApiError> {
    let current = get_upload_policy(db);
    let mut next = current.clone();
    if let (Some(cur), Some(new)) = (next.as_object_mut(), body.as_object()) {
        for (k, v) in new {
            cur.insert(k.clone(), v.clone());
        }
    }
    // 浅合并四个嵌套域
    for field in ["sizeLimits", "limits", "processing", "contentSafety"] {
        let body_field = body.get(field);
        let cur_field = current.get(field).cloned().unwrap_or(json!({}));
        let merged = match body_field {
            Some(f) if f.is_object() && !f.is_array() => {
                let mut m = cur_field;
                if let (Some(mo), Some(fo)) = (m.as_object_mut(), f.as_object()) {
                    for (k, v) in fo {
                        mo.insert(k.clone(), v.clone());
                    }
                }
                m
            }
            _ => cur_field,
        };
        next[field] = merged;
    }
    // providers 按名浅合并
    let mut providers = current["contentSafety"]["providers"].clone();
    if let Some(body_cs) = body.get("contentSafety") {
        if let Some(body_providers) = body_cs.get("providers").and_then(|v| v.as_object()) {
            for (name, patch) in body_providers {
                if patch.is_object() && !patch.is_array() {
                    let mut merged = providers.get(name).cloned().unwrap_or(json!({}));
                    if let (Some(mo), Some(po)) = (merged.as_object_mut(), patch.as_object()) {
                        for (k, v) in po {
                            mo.insert(k.clone(), v.clone());
                        }
                    }
                    providers[name] = merged;
                }
            }
        }
    }
    next["contentSafety"]["providers"] = providers;
    next["revision"] = body.get("revision").cloned().unwrap_or(Value::Null);
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_processing_roundtrip() {
        let nested = json!({ "enableCompression": true, "quality": 65, "convertTo": "webp" });
        let flat = processing_to_flat(&nested);
        assert_eq!(flat["compressionQuality"], json!(65));
        assert_eq!(flat["convertToWebp"], json!(true));
        assert_eq!(flat["convertToPng"], json!(false));
        let back = flat_to_processing(&flat);
        assert_eq!(back, nested);

        // mergeProcessing：convertToPng 优先级覆盖 webp
        let merged = merge_processing(
            &json!({ "quality": 80, "convertTo": "webp" }),
            &json!({ "convertToPng": true }),
        );
        assert_eq!(merged["convertTo"], json!("png"));
        // body 覆盖优先：convertToWebp=true 清除 convertToPng
        let merged2 = merge_processing(
            &json!({ "quality": 80, "convertTo": "png" }),
            &json!({ "convertToWebp": true }),
        );
        assert_eq!(merged2["convertTo"], json!("webp"));
    }

    #[test]
    fn test_normalize_policy() {
        let p = normalize_policy(&json!({
            "sizeLimits": { "anonymous": 1.4, "user": -5, "admin": 0 },
            "processing": { "quality": 101 },
            "defaultUserVisibility": "public",
            "allowedExtensions": ["png", "exe", "PNG"],
        }));
        assert_eq!(p["sizeLimits"]["anonymous"], json!(1)); // Math.round(1.4)=1
        assert_eq!(p["sizeLimits"]["user"], json!(50 * 1024 * 1024));
        assert_eq!(p["sizeLimits"]["admin"], json!(100 * 1024 * 1024));
        assert_eq!(p["processing"]["quality"], json!(101));
        assert_eq!(p["defaultUserVisibility"], json!("public"));
        assert_eq!(p["revision"], json!("initial"));
        let exts: Vec<String> = p["allowedExtensions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(exts, vec!["png"]);
    }

    #[test]
    fn test_content_safety_strips_api_key() {
        let cs = sanitize_content_safety(&json!({
            "enabled": true, "provider": "nsfw_detector", "autoBlacklistIp": true,
            "providers": { "nsfw_detector": { "apiUrl": "http://x", "apiKey": "secret" }, "evil": {} }
        }));
        assert_eq!(cs["enabled"], json!(true));
        assert_eq!(cs["provider"], json!("nsfw_detector"));
        assert_eq!(cs["providers"]["nsfw_detector"]["apiKey"], json!(""));
        assert!(cs["providers"].get("evil").is_none());
    }
}
