//! JWT 鉴权（jsonwebtoken HS256、7 天、tokenVersion 撤销）与请求守卫。

use axum::http::HeaderMap;
use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::models::User;
use crate::state::AppState;
use crate::utils::random_hex_64;

/// 登录态用户（verifyToken 返回形状）
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: String,
    pub username: String,
    pub role: String,
    pub status: String,
    pub token_version: i64,
    pub created_at: String,
    pub updated_at: String,
    pub last_login_at: Option<String>,
    pub require_password_change: bool,
}

impl AuthUser {
    pub fn is_admin(&self) -> bool {
        crate::models::normalize_user_role(&self.role) == "admin"
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    #[serde(rename = "userId")]
    user_id: String,
    username: String,
    role: String,
    tv: i64,
    exp: i64,
    iat: i64,
}

/// getJwtSecret：JWT_SECRET env → settings jwtSecret → 随机生成并持久化（容忍并发首次写入竞争）。
pub fn get_jwt_secret(state: &AppState) -> Result<String, ApiError> {
    if let Some(secret) = &state.config.jwt_secret {
        return Ok(secret.clone());
    }
    if let Some(value) = state.db.get_setting("jwtSecret") {
        if let Some(s) = value.as_str() {
            if !s.is_empty() {
                return Ok(s.to_string());
            }
        }
    }
    let secret = random_hex_64();
    if state
        .db
        .insert_setting("jwtSecret", &serde_json::json!(secret))
        .is_err()
    {
        if let Some(value) = state.db.get_setting("jwtSecret") {
            if let Some(s) = value.as_str() {
                if !s.is_empty() {
                    return Ok(s.to_string());
                }
            }
        }
        return Err(ApiError::internal("初始化 JWT 密钥失败"));
    }
    Ok(secret)
}

/// generateToken：查库取 tokenVersion，签发 7 天 HS256。
pub fn generate_token(state: &AppState, user: &User) -> Result<String, ApiError> {
    let secret = get_jwt_secret(state)?;
    let claims = Claims {
        user_id: user.id.clone(),
        username: user.username.clone(),
        role: crate::models::normalize_user_role(&user.role),
        tv: user.token_version.max(1),
        exp: (Utc::now() + Duration::days(7)).timestamp(),
        iat: Utc::now().timestamp(),
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|_| ApiError::internal("生成 Token 失败"))
}

/// verifyToken：坏签名 / 缺 userId / 用户缺失或禁用 / tv 不匹配 → None。
pub fn verify_token(state: &AppState, token: &str) -> Option<AuthUser> {
    let secret = get_jwt_secret(state).ok()?;
    let mut validation = Validation::new(jsonwebtoken::Algorithm::HS256);
    validation.leeway = 0;
    validation.validate_exp = true;
    let data = decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .ok()?;
    let user = state.db.find_user_by_id_active(&data.claims.user_id)?;
    // tokenVersion 不匹配 = 已改密/改名/重置
    if data.claims.tv.max(1) != user.token_version.max(1) {
        return None;
    }
    Some(AuthUser {
        id: user.id,
        username: user.username,
        role: crate::models::normalize_user_role(&user.role),
        status: user.status,
        token_version: user.token_version,
        created_at: user.created_at,
        updated_at: user.updated_at,
        last_login_at: user.last_login_at,
        require_password_change: user.require_password_change,
    })
}

/// extractToken：仅 `Authorization: Bearer`。
pub fn extract_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get("authorization")?.to_str().ok()?;
    if let Some(token) = value.strip_prefix("Bearer ") {
        return Some(token.to_string());
    }
    None
}

/// getAuthUser：token 有效 → AuthUser（不抛错，匿名为 None）。
pub fn get_auth_user(state: &AppState, headers: &HeaderMap) -> Option<AuthUser> {
    let token = extract_token(headers)?;
    let decoded = verify_token(state, &token)?;
    Some(decoded)
}

/// requireAuthUser：401 未登录；requirePasswordChange 门禁（放行 4 路由）。
pub fn require_auth_user(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
) -> Result<AuthUser, ApiError> {
    let user = get_auth_user(state, headers)
        .ok_or_else(|| ApiError::unauthorized("未登录或登录已失效"))?;
    const PASSWORD_CHANGE_ALLOWLIST: [&str; 4] = [
        "/api/admin/password",
        "/api/auth/verify",
        "/api/auth/logout",
        "/api/auth/login",
    ];
    if user.require_password_change && !PASSWORD_CHANGE_ALLOWLIST.contains(&path) {
        return Err(ApiError::forbidden("请先修改初始密码后再继续操作"));
    }
    Ok(user)
}

/// requireAdmin。
pub fn require_admin(
    state: &AppState,
    headers: &HeaderMap,
    path: &str,
) -> Result<AuthUser, ApiError> {
    let user = require_auth_user(state, headers, path)?;
    if crate::models::normalize_user_role(&user.role) != "admin" {
        return Err(ApiError::forbidden("需要管理员权限"));
    }
    Ok(user)
}

/// 客户端 IP：TRUST_PROXY=1 才读 X-Forwarded-For（h3 getRequestIP 语义：XFF 首段）。
pub fn client_ip(
    state: &AppState,
    headers: &HeaderMap,
    addr: Option<std::net::SocketAddr>,
) -> String {
    if state.config.trust_proxy {
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            if let Some(first) = xff.split(',').next() {
                let ip = first.trim();
                if !ip.is_empty() {
                    return ip.to_string();
                }
            }
        }
    }
    addr.map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::User;

    fn test_user(tv: i64) -> User {
        User {
            id: "u1".into(),
            username: "tester".into(),
            password: String::new(),
            role: "admin".into(),
            status: "active".into(),
            require_password_change: false,
            token_version: tv,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
            last_login_at: None,
        }
    }

    fn test_state() -> (tempfile::TempDir, crate::state::AppState) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path());
        let mut config = crate::config::Config::from_env();
        config.data_root = dir.path().to_path_buf();
        config.jwt_secret = Some("test-secret".into());
        config.trust_proxy = false;
        (dir, crate::state::AppState::new(config, db))
    }

    #[test]
    fn test_jwt_roundtrip_and_revocation() {
        let (_dir, state) = test_state();
        let user = test_user(1);
        state.db.insert_user(&user).unwrap();

        let token = generate_token(&state, &user).unwrap();
        let auth = verify_token(&state, &token).expect("token 应有效");
        assert_eq!(auth.id, "u1");
        assert_eq!(auth.username, "tester");
        assert!(auth.is_admin());

        // tv 撤销：改 tokenVersion 后旧 token 失效
        state
            .db
            .update_user_set("u1", None, None, None, None, None, Some(2), None)
            .unwrap();
        assert!(verify_token(&state, &token).is_none());

        // 新 token 生效
        let user2 = state.db.find_user_by_id("u1").unwrap();
        let token2 = generate_token(&state, &user2).unwrap();
        assert!(verify_token(&state, &token2).is_some());

        // 禁用后失效
        state
            .db
            .update_user_set("u1", None, None, None, Some("disabled"), None, None, None)
            .unwrap();
        assert!(verify_token(&state, &token2).is_none());

        // 坏签名
        assert!(verify_token(&state, "garbage.token.here").is_none());
    }
}
