use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Value};

use crate::{
    domain::{strip_model_id_markers, ApiProtocol, AppType, ProviderStatus},
    parser,
};

use super::{auth, nonempty_str, SourceError, TIERS};

pub(super) struct CopyModel {
    pub id: String,
    pub display_name: Option<String>,
    pub one_m: bool,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    pub pi_api: Option<String>,
    pub pi_base_url: Option<String>,
}

impl CopyModel {
    fn new(id: &str, name: Option<&Value>, raw: &Value) -> Self {
        Self {
            id: id.into(),
            display_name: name.and_then(nonempty_str).map(str::to_owned),
            one_m: false,
            context_window: positive_number(&raw["contextWindow"]),
            max_tokens: positive_number(&raw["maxTokens"]),
            pi_api: None,
            pi_base_url: None,
        }
    }
}

pub(super) struct CopySource {
    pub app: AppType,
    pub protocol: ApiProtocol,
    pub base_url: String,
    pub full_url: bool,
    pub models: Vec<CopyModel>,
    pub default_model: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub auth: auth::Auth,
    pub explicit_auth: bool,
    pub usage: Option<Value>,
    pub changes: Vec<String>,
}

impl CopySource {
    pub(super) fn parse(app: AppType, settings: &str, meta: &str) -> Result<Self, SourceError> {
        let settings: Value = serde_json::from_str(settings).map_err(|_| "来源配置 JSON 无效")?;
        let meta: Value = serde_json::from_str(meta).map_err(|_| "来源元数据 JSON 无效")?;
        if !settings.is_object() || !(meta.is_object() || meta.is_null()) {
            return Err("来源配置或元数据格式无效");
        }

        let mut config = if app == AppType::Codex {
            let text = settings["config"]
                .as_str()
                .ok_or("来源缺少 Codex TOML 配置")?;
            Some(toml::from_str::<toml::Table>(text).map_err(|_| "来源 Codex TOML 格式无效")?)
        } else {
            None
        };
        // The tester may look up a catalog on disk. Copy only the inline catalog or model.
        let external_catalog = config
            .as_mut()
            .and_then(|c| c.remove("model_catalog_json"))
            .is_some();
        let provider = config.as_ref().and_then(|config| {
            let provider = config.get("model_provider")?.as_str()?;
            config.get("model_providers")?.get(provider)
        });
        auth::validate_source_auth(app, &settings, provider)?;
        let mut headers = auth::Headers::read(app, &settings, &meta, provider)?;
        let explicit_auth = headers.has_explicit_auth();
        let mut parser_input = settings.clone();
        // Claude and Codex's tester parsers require a key even for explicit-only auth.
        // The placeholder is only for parsing; resolve_auth always uses the validated header instead.
        if explicit_auth {
            match app {
                AppType::Claude => {
                    if let Some(env) = parser_input["env"].as_object_mut() {
                        env.insert(
                            "ANTHROPIC_AUTH_TOKEN".into(),
                            json!("copy-parser-placeholder"),
                        );
                    }
                }
                AppType::Codex => {
                    parser_input["auth"] = json!({"OPENAI_API_KEY": "copy-parser-placeholder"})
                }
                AppType::Pi => {}
            }
        }
        if let Some(config) = &config {
            parser_input["config"] =
                json!(toml::to_string(config).map_err(|_| "来源 Codex TOML 格式无效")?);
        }
        let snapshot = parser::parse_provider(
            app,
            "",
            "",
            &parser_input.to_string(),
            &meta.to_string(),
            Vec::new(),
        );
        match snapshot.status {
            ProviderStatus::Ready => {}
            ProviderStatus::ManagedAuthSkipped => return Err("不支持复制托管认证"),
            ProviderStatus::UnsupportedProtocol => {
                return Err("不支持复制此来源协议（包括 Bedrock）")
            }
            ProviderStatus::ConfigError => return Err("来源配置无效、缺少可内联复制的模型或认证"),
        }
        super::clean_url(&snapshot.endpoint).ok_or("来源 Base URL 无效或包含凭据、查询或片段")?;
        let auth = headers.resolve_auth(&snapshot, &meta)?;
        let mut changes = Vec::new();
        if external_catalog {
            changes.push("过滤：不读取或复制 Codex 外部模型目录".into());
        }

        let mut models = Vec::new();
        let mut seen = HashSet::new();
        let mut filtered = app == AppType::Claude
            && meta["stackModels"]
                .as_array()
                .is_some_and(|stack| stack.len() != snapshot.models.len());
        let mut pi_model_options = false;
        let mut add = |model: CopyModel| {
            if !model.id.is_empty()
                && !model.id.chars().any(char::is_control)
                && seen.insert(model.id.clone())
            {
                models.push(model);
            } else {
                filtered = true;
            }
        };
        match app {
            AppType::Claude => {
                for model in &snapshot.models {
                    add(CopyModel {
                        id: model.model_id.clone(),
                        display_name: model.display_name.clone(),
                        one_m: model
                            .id_markers
                            .iter()
                            .any(|marker| marker.eq_ignore_ascii_case("1M")),
                        ..CopyModel::new(&model.model_id, None, &Value::Null)
                    });
                }
            }
            AppType::Codex => {
                if let Some(entries) = settings["modelCatalog"]["models"].as_array() {
                    for model in entries {
                        add(CopyModel::new(
                            nonempty_str(&model["model"]).unwrap_or_default(),
                            model.get("displayName"),
                            model,
                        ));
                    }
                }
            }
            AppType::Pi => {
                for model in settings["models"].as_array().into_iter().flatten() {
                    let mut model_copy = CopyModel::new(
                        nonempty_str(&model["id"]).unwrap_or_default(),
                        model.get("name"),
                        model,
                    );
                    if ["headers", "apiKey", "authHeader"]
                        .iter()
                        .any(|key| !model[*key].is_null())
                    {
                        return Err("不支持复制带有独立认证或请求头的 Pi 模型");
                    }
                    model_copy.pi_api = nonempty_str(&model["api"]).map(str::to_owned);
                    model_copy.pi_base_url = nonempty_str(&model["baseUrl"]).map(str::to_owned);
                    pi_model_options |= has_other_keys(
                        model,
                        &["id", "name", "contextWindow", "maxTokens", "api", "baseUrl"],
                    );
                    add(model_copy);
                }
            }
        }
        if filtered {
            changes.push("过滤：去除重复或无效的来源模型条目".into());
        }
        let default_model = match app {
            AppType::Claude => ["ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL"]
                .iter()
                .filter_map(|key| nonempty_str(&settings["env"][*key]))
                .map(|id| strip_model_id_markers(id).0)
                .find(|id| seen.contains(id)),
            AppType::Codex => config
                .as_ref()
                .and_then(|t| t.get("model"))
                .and_then(toml::Value::as_str)
                .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
                .map(str::to_owned),
            AppType::Pi => None,
        };
        if let Some(id) = default_model.as_deref().filter(|id| !seen.contains(*id)) {
            models.push(CopyModel::new(id, None, &Value::Null));
            changes.push("转换：补入来源实际默认模型（不在模型目录中）".into());
        }
        if models.is_empty() {
            return Err("来源没有可复制的模型");
        }
        if snapshot.custom_user_agent.is_some()
            || snapshot.client_emulation.is_some()
            || snapshot.local_proxy_body_patch.is_some()
        {
            changes.push("过滤：不复制客户端仿真、自定义 User-Agent 或代理请求体改写".into());
        }
        if app == AppType::Claude {
            let env = &settings["env"];
            if TIERS
                .iter()
                .any(|(_, key)| nonempty_str(&env[*key]).is_some())
            {
                changes.push("过滤：目标不支持 Claude 专用档位映射，仅保留对应模型".into());
            }
            if !env["CLAUDE_CODE_MAX_OUTPUT_TOKENS"].is_null()
                || !env["MAX_THINKING_TOKENS"].is_null()
            {
                changes.push("过滤：不复制 Claude 专用输出和思考 token 设置".into());
            }
        }
        if pi_model_options {
            changes.push("过滤：不复制 Pi 模型的 compat、思考级别等客户端专属选项".into());
        }
        let unknown_fields = match app {
            AppType::Claude => {
                has_other_keys(
                    &settings,
                    &[
                        "env",
                        "api_format",
                        "openrouter_compat_mode",
                        "apiKey",
                        "api_key",
                    ],
                ) || has_other_keys(
                    &settings["env"],
                    &[
                        "ANTHROPIC_BASE_URL",
                        "ANTHROPIC_AUTH_TOKEN",
                        "ANTHROPIC_API_KEY",
                        "OPENROUTER_API_KEY",
                        "OPENAI_API_KEY",
                        "GEMINI_API_KEY",
                        "ANTHROPIC_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "ANTHROPIC_DEFAULT_FABLE_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
                        "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
                        "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
                        "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
                        "MAX_THINKING_TOKENS",
                    ],
                )
            }
            AppType::Codex => {
                has_other_keys(&settings, &["auth", "config", "modelCatalog"])
                    || has_other_keys(&settings["auth"], &["OPENAI_API_KEY", "auth_mode"])
                    || config.as_ref().is_some_and(|c| {
                        c.keys().any(|key| {
                            !["model_provider", "model", "model_providers", "base_url"]
                                .contains(&key.as_str())
                        }) || c
                            .get("model_providers")
                            .and_then(toml::Value::as_table)
                            .is_some_and(|t| t.len() > 1)
                    })
                    || provider.and_then(toml::Value::as_table).is_some_and(|t| {
                        t.keys().any(|key| {
                            ![
                                "name",
                                "base_url",
                                "wire_api",
                                "http_headers",
                                "experimental_bearer_token",
                                "requires_openai_auth",
                            ]
                            .contains(&key.as_str())
                        })
                    })
            }
            AppType::Pi => has_other_keys(
                &settings,
                &[
                    "baseUrl",
                    "api",
                    "apiKey",
                    "authHeader",
                    "headers",
                    "models",
                ],
            ),
        } || has_other_keys(
            &meta,
            &[
                "apiFormat",
                "isFullUrl",
                "usage_script",
                "apiKeyField",
                "stackModels",
                "customUserAgent",
                "localProxyRequestOverrides",
            ],
        ) || has_other_keys(
            &meta["localProxyRequestOverrides"],
            if app == AppType::Claude {
                &["headers", "body"]
            } else {
                &["body"]
            },
        );
        if unknown_fields {
            changes.push("过滤：不复制其它客户端专属字段和元数据".into());
        }

        Ok(Self {
            app,
            protocol: snapshot.protocol,
            base_url: snapshot.endpoint,
            full_url: snapshot.full_url,
            models,
            default_model,
            headers: headers.custom,
            auth,
            explicit_auth,
            usage: meta.get("usage_script").filter(|v| !v.is_null()).cloned(),
            changes,
        })
    }
}

fn has_other_keys(value: &Value, allowed: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|obj| obj.keys().any(|key| !allowed.contains(&key.as_str())))
}

fn positive_number(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n > 0)
}
