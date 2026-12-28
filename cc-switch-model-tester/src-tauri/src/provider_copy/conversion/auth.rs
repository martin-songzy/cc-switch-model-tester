use std::collections::BTreeMap;

use serde_json::Value;

use crate::domain::{ApiProtocol, AppType, CredentialKind, ProviderSnapshot};

use super::{nonempty_str, SourceError};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scheme {
    Bearer,
    AnthropicKey,
    GeminiKey,
}

pub(super) struct Auth {
    pub scheme: Scheme,
    pub key: String,
}

pub(super) struct Headers {
    pub custom: BTreeMap<String, String>,
    explicit: Option<Auth>,
}

impl Headers {
    pub(super) fn read(
        app: AppType,
        settings: &Value,
        meta: &Value,
        codex_provider: Option<&toml::Value>,
    ) -> Result<Self, SourceError> {
        let mut headers = Self {
            custom: BTreeMap::new(),
            explicit: None,
        };
        if app == AppType::Codex {
            if let Some(value) = codex_provider.and_then(|p| p.get("http_headers")) {
                let table = value.as_table().ok_or("自定义请求头配置无效")?;
                for (name, value) in table {
                    headers.add(app, name, value.as_str())?;
                }
            }
        } else {
            let value = match app {
                AppType::Claude => meta["localProxyRequestOverrides"].get("headers"),
                AppType::Pi => settings.get("headers"),
                AppType::Codex => unreachable!(),
            };
            if let Some(value) = value.filter(|v| !v.is_null()) {
                let object = value.as_object().ok_or("自定义请求头配置无效")?;
                for (name, value) in object {
                    headers.add(app, name, value.as_str())?;
                }
            }
        }
        Ok(headers)
    }

    pub(super) fn has_explicit_auth(&self) -> bool {
        self.explicit.is_some()
    }

    fn add(&mut self, app: AppType, name: &str, value: Option<&str>) -> Result<(), SourceError> {
        let value = value.ok_or("自定义请求头必须是字面字符串")?;
        if name.is_empty()
            || !name.bytes().all(is_header_name_byte)
            || value.bytes().any(|c| c.is_ascii_control() && c != b'\t')
        {
            return Err("自定义请求头格式无效");
        }
        let name = name.to_ascii_lowercase();
        if matches!(name.as_str(), "host" | "proxy-authorization") {
            return Err("不可复制改写目标主机或代理认证的请求头");
        }
        let (scheme, key) = match name.as_str() {
            "authorization" => {
                let (_, token) = value
                    .trim()
                    .split_once(' ')
                    .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                    .ok_or("仅支持可等价写入目标的显式 Bearer 认证")?;
                (Scheme::Bearer, token.trim())
            }
            "x-api-key" => (Scheme::AnthropicKey, value.trim()),
            "x-goog-api-key" => (Scheme::GeminiKey, value.trim()),
            _ => {
                if dynamic_reference(value, app == AppType::Pi) {
                    return Err("不可复制动态请求头");
                }
                if let Some(previous) = self.custom.insert(name, value.to_owned()) {
                    if previous != value {
                        return Err("自定义请求头存在冲突的重复值");
                    }
                }
                return Ok(());
            }
        };
        validate_key(key, app == AppType::Pi && scheme != Scheme::Bearer)?;
        if let Some(auth) = &self.explicit {
            if auth.scheme != scheme || auth.key != key {
                return Err("存在多种或相互冲突的显式认证，不能等价复制");
            }
        } else {
            self.explicit = Some(Auth {
                scheme,
                key: key.to_owned(),
            });
        }
        Ok(())
    }

    pub(super) fn resolve_auth(
        &mut self,
        snapshot: &ProviderSnapshot,
        meta: &Value,
    ) -> Result<Auth, SourceError> {
        if let Some(auth) = self.explicit.take() {
            return Ok(auth);
        }
        let credential = snapshot.credential.as_ref().ok_or("来源未配置认证")?;
        let scheme = match credential.kind {
            CredentialKind::AuthToken | CredentialKind::BearerKey => {
                if snapshot.app == AppType::Codex
                    && snapshot.protocol == ApiProtocol::AnthropicMessages
                    && meta["apiKeyField"].as_str() == Some("ANTHROPIC_API_KEY")
                {
                    Scheme::AnthropicKey
                } else {
                    Scheme::Bearer
                }
            }
            CredentialKind::ApiKeyHeader => Scheme::AnthropicKey,
            CredentialKind::GeminiKey => Scheme::GeminiKey,
            _ => return Err("来源认证无法安全复制"),
        };
        validate_key(&credential.secret, snapshot.app == AppType::Pi)?;
        Ok(Auth {
            scheme,
            key: credential.secret.clone(),
        })
    }
}

impl Auth {
    pub(super) fn target_scheme(
        &self,
        app: AppType,
        source_protocol: ApiProtocol,
        target_protocol: ApiProtocol,
        explicit: bool,
    ) -> Result<Scheme, &'static str> {
        use ApiProtocol::{AnthropicMessages, GeminiNative, OpenAiChat, OpenAiResponses};

        let native = match target_protocol {
            AnthropicMessages => Scheme::AnthropicKey,
            GeminiNative => Scheme::GeminiKey,
            OpenAiChat | OpenAiResponses => Scheme::Bearer,
            ApiProtocol::BedrockConverseStream => return Err("Bedrock 协议不可复制"),
        };
        let scheme = if !explicit
            && (source_protocol != target_protocol
                || target_protocol != AnthropicMessages
                    && !(app == AppType::Pi && self.scheme == Scheme::Bearer))
        {
            native
        } else {
            self.scheme
        };
        let representable = scheme == native
            || (scheme == Scheme::Bearer
                && (target_protocol == AnthropicMessages || app == AppType::Pi));
        if !representable || (app == AppType::Codex && target_protocol == GeminiNative) {
            return Err("目标不能等价写入来源认证，不能移除或改写显式认证头");
        }
        if app == AppType::Pi && dynamic_reference(&self.key, true) {
            return Err("目标 Pi 可能把此认证值作为环境变量，无法安全复制");
        }
        Ok(scheme)
    }
}

pub(super) fn validate_source_auth(
    app: AppType,
    settings: &Value,
    codex_provider: Option<&toml::Value>,
) -> Result<(), SourceError> {
    match app {
        AppType::Claude => {
            for key in [
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_API_KEY",
                "OPENROUTER_API_KEY",
                "OPENAI_API_KEY",
                "GEMINI_API_KEY",
            ] {
                validate_raw_key(&settings["env"][key], false)?;
            }
            validate_raw_key(&settings["apiKey"], false)?;
            validate_raw_key(&settings["api_key"], false)?;
        }
        AppType::Codex => {
            let auth = &settings["auth"];
            let has_tokens = auth.get("tokens").is_some_and(|v| {
                !v.is_null() && !v.as_object().is_some_and(|tokens| tokens.is_empty())
            });
            let managed_mode = auth["auth_mode"]
                .as_str()
                .is_some_and(|mode| !mode.eq_ignore_ascii_case("apikey"));
            if has_tokens || managed_mode {
                return Err("不支持复制托管认证");
            }
            validate_raw_key(&auth["OPENAI_API_KEY"], false)?;
            if let Some(provider) = codex_provider {
                for field in ["env_key", "env_http_headers", "auth", "command"] {
                    if provider.get(field).is_some_and(|v| match v {
                        toml::Value::String(s) => !s.trim().is_empty(),
                        toml::Value::Table(t) => !t.is_empty(),
                        _ => true,
                    }) {
                        return Err("不支持复制依赖环境变量或命令的 Codex 认证");
                    }
                }
                let token = provider.get("experimental_bearer_token");
                if token
                    .and_then(toml::Value::as_str)
                    .is_some_and(|s| dynamic_reference(s, false))
                {
                    return Err("不支持复制动态认证");
                }
                if provider
                    .get("requires_openai_auth")
                    .and_then(toml::Value::as_bool)
                    == Some(true)
                    && nonempty_str(&auth["OPENAI_API_KEY"]).is_none()
                    && !token
                        .and_then(toml::Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                {
                    return Err("不支持复制依赖 OpenAI 登录的认证");
                }
            }
        }
        AppType::Pi => validate_raw_key(&settings["apiKey"], true)?,
    }
    Ok(())
}

fn validate_raw_key(value: &Value, pi: bool) -> Result<(), SourceError> {
    if !value.is_null() && !value.is_string() {
        return Err("认证字段必须是字面字符串");
    }
    if value.as_str().is_some_and(|s| dynamic_reference(s, pi)) {
        return Err("不支持复制环境变量、命令或其他动态认证");
    }
    Ok(())
}

fn validate_key(key: &str, pi: bool) -> Result<(), SourceError> {
    if key.is_empty() || !key.bytes().all(|c| c.is_ascii_graphic()) {
        return Err("认证值为空或不能等价写入目标客户端");
    }
    if dynamic_reference(key, pi) {
        return Err("不支持复制环境变量、命令或其他动态认证");
    }
    Ok(())
}

pub(super) fn dynamic_reference(value: &str, pi: bool) -> bool {
    let value = value.trim();
    value.starts_with(['!', '$', '@', '`'])
        || value.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("env:"))
        || value.contains("${")
        || value.contains("$(")
        || value.contains("{{")
        || (value.starts_with('%') && value.ends_with('%') && value.len() > 2)
        // Pi resolves bare environment names as well as literal strings. Do not inspect the environment.
        || (pi
            && value.bytes().next().is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
            && value.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
}

fn is_header_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}
