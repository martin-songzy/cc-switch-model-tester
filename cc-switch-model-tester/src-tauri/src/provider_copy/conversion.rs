use std::collections::{BTreeMap, HashSet};

use reqwest::Url;
use serde_json::{json, Value};

use crate::{
    domain::{strip_model_id_markers, ApiProtocol, AppType},
    error::{AppError, AppErrorKind},
};

use super::{Edit, Generated, Source, Target};

mod auth;
mod source;

use auth::Scheme;
use source::{CopyModel, CopySource};

type SourceError = &'static str;

const TIERS: [(&str, &str); 4] = [
    ("haiku", "ANTHROPIC_DEFAULT_HAIKU_MODEL"),
    ("sonnet", "ANTHROPIC_DEFAULT_SONNET_MODEL"),
    ("opus", "ANTHROPIC_DEFAULT_OPUS_MODEL"),
    ("fable", "ANTHROPIC_DEFAULT_FABLE_MODEL"),
];

pub(super) fn convert(
    source: &Source,
    app: AppType,
    id: String,
    name: String,
    edit: Option<Edit>,
) -> Result<Generated, AppError> {
    let invalid = |message| AppError::new(AppErrorKind::ProviderConfigInvalid, message);
    if source.schema != 31 {
        return Err(invalid("仅支持 schema 31 的供应商转换"));
    }
    let source_app =
        AppType::from_db_str(&source.row.app_type).ok_or_else(|| invalid("来源应用类型无效"))?;
    let copy_source = CopySource::parse(source_app, &source.row.settings_config, &source.row.meta)
        .map_err(invalid)?;
    let generated = convert_to(&copy_source, &source.endpoints, app, id, name, edit);
    // URL paths and model IDs can also contain an accidentally pasted credential.
    let key = copy_source.auth.key.as_str();
    let view = &generated.view;
    if std::iter::once(&view.edit.base_url)
        .chain(&view.edit.endpoints)
        .chain(&view.available_models)
        .chain([&view.edit.id, &view.edit.name])
        .any(|value| value == key || (key.len() >= 6 && value.contains(key)))
    {
        return Err(invalid("可见字段中疑似包含认证值，已停止预览"));
    }
    Ok(generated)
}

fn convert_to(
    source: &CopySource,
    source_endpoints: &[String],
    app: AppType,
    id: String,
    name: String,
    edit: Option<Edit>,
) -> Generated {
    use ApiProtocol::{AnthropicMessages, GeminiNative, OpenAiResponses};

    let available_models: Vec<_> = source.models.iter().map(|model| model.id.clone()).collect();
    // Neither the client formats nor the verified upstream rules specify a model-count cap.
    let max_models = None;
    let has_usage = source.usage.is_some();
    let initial = edit.is_none();
    let mut changes = source.changes.clone();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut edit = edit.unwrap_or_else(|| {
        let default_model = source.default_model.clone().unwrap_or_else(|| {
            changes.push("默认：来源无可用的独立默认模型，选用首个模型".into());
            available_models[0].clone()
        });
        let tiers = if app == AppType::Claude {
            changes.push("默认：Claude 四个档位使用默认模型，可分别调整".into());
            TIERS
                .into_iter()
                .map(|(tier, _)| (tier.to_owned(), default_model.clone()))
                .collect()
        } else {
            BTreeMap::new()
        };
        Edit {
            id,
            name,
            base_url: source.base_url.clone(),
            protocol: source.protocol.db_str().into(),
            models: available_models.clone(),
            default_model,
            endpoints: source_endpoints.to_vec(),
            copy_usage: has_usage,
            full_url: source.full_url,
            tiers,
        }
    });

    if app == source.app {
        errors.push("目标必须是另一个客户端".into());
    }
    let base = clean_url(&source.base_url).expect("source URL was validated during parsing");
    let edited_url = clean_url(&edit.base_url)
        .filter(|url| url.origin() == base.origin() && !managed_endpoint(url));
    if edited_url.is_none() {
        // Do not echo a manually pasted URL with userinfo, query parameters, or fragments.
        edit.base_url.clear();
        errors.push("Base URL 必须与来源同源，且不得包含用户信息、查询、片段或托管认证端点".into());
    } else if edit.base_url != source.base_url {
        changes.push("转换：调整同源 Base URL 路径".into());
    }
    let mut seen_endpoints = HashSet::new();
    let mut unsafe_endpoint = false;
    let mut duplicate_endpoint = false;
    edit.endpoints.retain(|endpoint| {
        let allowed = clean_url(endpoint).is_some_and(|url| {
            !managed_endpoint(&url)
                && (url.origin() == base.origin() || source_endpoints.contains(endpoint))
        });
        if !allowed {
            unsafe_endpoint = true;
            return false;
        }
        if !seen_endpoints.insert(endpoint.clone()) {
            duplicate_endpoint = true;
            return false;
        }
        true
    });
    if unsafe_endpoint {
        if initial {
            changes.push("过滤：不复制有凭据、无效或托管认证的候选端点".into());
        } else {
            errors.push(
                "候选端点必须同源或是来源已有端点，且不得有用户信息、查询、片段或托管认证".into(),
            );
        }
    }
    if duplicate_endpoint {
        changes.push("过滤：去除重复候选端点".into());
    }

    let target_protocol = match parse_protocol(&edit.protocol) {
        Some(GeminiNative) if app == AppType::Codex => {
            errors.push("Gemini → Codex：请手选目标协议并核对同源端点".into());
            None
        }
        Some(protocol) => Some(protocol),
        None => {
            edit.protocol.clear();
            errors.push("目标协议无效或不受支持".into());
            None
        }
    };
    if source.protocol == GeminiNative && app == AppType::Codex {
        warnings.push("请确认此同源端点确实支持所选协议；预览不会联网验证".into());
    }
    if target_protocol.is_some_and(|p| p != source.protocol) {
        changes.push("转换：按所选协议生成配置，请核对上游支持情况".into());
    }
    if app == AppType::Pi
        && source
            .headers
            .values()
            .any(|value| auth::dynamic_reference(value, true))
    {
        errors.push("Pi 可能将请求头值解释为环境变量或命令，无法安全复制".into());
    }
    if edit.full_url && app == AppType::Pi {
        errors.push("Pi 不支持完整 URL；请关闭并核对 Base URL 路径".into());
    }
    if edit.full_url != source.full_url {
        changes.push("转换：调整完整 URL 模式，请核对端点路径".into());
    }

    let selection = select_models(
        &available_models,
        &edit.models,
        &edit.default_model,
        max_models,
    );
    let chosen_models = std::mem::replace(&mut edit.models, selection.models);
    if selection.unknown {
        errors.push("模型选择包含来源中不存在的模型".into());
    }
    if selection.deduplicated {
        changes.push("过滤：去除重复的所选模型".into());
    }
    if selection.truncated {
        let omitted = available_models
            .iter()
            .filter(|m| chosen_models.contains(m) && !edit.models.contains(m))
            .cloned()
            .collect::<Vec<_>>();
        changes.push(format!(
            "过滤：超出数量上限，已保留默认模型，未复制：{}",
            omitted.join("、")
        ));
    }
    if edit.models.is_empty() {
        errors.push("至少选择一个模型".into());
    }
    if !edit.models.contains(&edit.default_model) {
        if !available_models.contains(&edit.default_model) {
            edit.default_model.clear();
        }
        errors.push("默认模型必须包含在所选模型中".into());
    }
    if app == AppType::Claude {
        edit.tiers.retain(|tier, model| {
            let valid = TIERS.iter().any(|(name, _)| tier == name) && edit.models.contains(model);
            if !valid {
                errors.push("Claude 档位必须是 haiku、sonnet、opus、fable，且对应已选模型".into());
            }
            valid
        });
    } else if !edit.tiers.is_empty() {
        edit.tiers.clear();
        errors.push("仅 Claude 支持配置模型档位".into());
    }

    if app == AppType::Pi {
        if let Some(pos) = edit.models.iter().position(|id| *id == edit.default_model) {
            edit.models[..=pos].rotate_right(1);
        }
        changes.push(
            "转换：Pi 没有独立默认模型字段，将所选默认模型排在首位，不修改客户端默认模型".into(),
        );
    }
    let selected: Vec<_> = edit
        .models
        .iter()
        .filter_map(|id| source.models.iter().find(|model| &model.id == id))
        .collect();
    let override_cannot_migrate = selected.iter().any(|model| {
        model
            .pi_api
            .as_deref()
            .is_some_and(|api| target_protocol.map(pi_api) != Some(api))
            || model.pi_base_url.as_deref().is_some_and(|raw| {
                clean_url(raw).is_none_or(|url| Some(&url) != edited_url.as_ref())
            })
    });
    if override_cannot_migrate {
        errors
            .push("所选 Pi 模型有无法等价复制的协议或端点覆盖，请取消选择或匹配其同源配置".into());
    }
    if app == AppType::Claude
        && selected
            .iter()
            .any(|model| strip_model_id_markers(&model.id).0 != model.id)
    {
        errors.push("所选模型包含会被 Claude 当作展示标记或空白剥离的 ID，无法原样复制".into());
    }
    if app != AppType::Claude && selected.iter().any(|m| m.one_m) {
        changes.push("过滤：移除 Claude 专用 [1M] 展示标记，保留上游模型 ID".into());
    }
    if app == AppType::Claude && selected.iter().any(|m| m.context_window.is_some()) {
        changes.push("过滤：Claude 模型列表不保存数值形式的上下文窗口".into());
    }
    if app != AppType::Pi && selected.iter().any(|m| m.max_tokens.is_some()) {
        changes.push("过滤：目标模型目录不保存逐模型的最大输出 tokens".into());
    }
    let scheme = target_protocol.and_then(|protocol| {
        match source
            .auth
            .target_scheme(app, source.protocol, protocol, source.explicit_auth)
        {
            Ok(scheme) => {
                if source.explicit_auth {
                    changes.push("转换：保留显式认证的形态与值，不再写入回退认证".into());
                } else if scheme != source.auth.scheme {
                    changes.push("转换：隐式密钥按新协议改用对应认证头，未修改密钥值".into());
                }
                Some(scheme)
            }
            Err(message) => {
                errors.push(message.into());
                None
            }
        }
    });
    let needs_proxy = match app {
        AppType::Claude => {
            edit.full_url
                || !source.headers.is_empty()
                || target_protocol.is_some_and(|p| p != AnthropicMessages)
        }
        AppType::Codex => edit.full_url || target_protocol.is_some_and(|p| p != OpenAiResponses),
        AppType::Pi => false,
    };
    if needs_proxy {
        warnings.push("此配置需要在 cc-switch 启用对应客户端的本地代理".into());
    }
    if !has_usage {
        edit.copy_usage = false;
    } else if edit.copy_usage && edited_url.is_some() {
        changes.push("转换：完整保留余额脚本及原启用状态，可取消".into());
    } else if !edit.copy_usage {
        changes.push("过滤：不复制用量查询配置".into());
    }

    let (settings, meta) = match (target_protocol, scheme) {
        (Some(protocol), Some(scheme)) if errors.is_empty() => {
            match build_target(source, app, &edit, protocol, scheme, needs_proxy, &selected) {
                Ok(values) => values,
                Err(message) => {
                    errors.push(message.into());
                    (Value::Null, Value::Null)
                }
            }
        }
        _ => (Value::Null, Value::Null),
    };
    let auth_hint = match (scheme, source.explicit_auth) {
        (None, _) => "认证待确认（值已隐藏）",
        (Some(_), true) => "显式认证（值已隐藏）",
        (Some(_), false) => "字面密钥（值已隐藏）",
    };
    Generated {
        view: Target {
            app,
            edit,
            available_models,
            max_models,
            auth_hint: auth_hint.into(),
            has_usage,
            needs_proxy,
            changes,
            warnings,
            errors,
        },
        settings,
        meta,
    }
}

fn build_target(
    source: &CopySource,
    app: AppType,
    edit: &Edit,
    protocol: ApiProtocol,
    scheme: Scheme,
    needs_proxy: bool,
    models: &[&CopyModel],
) -> Result<(Value, Value), &'static str> {
    let key = &source.auth.key;
    let api_format = if protocol == ApiProtocol::AnthropicMessages {
        "anthropic"
    } else {
        protocol.db_str()
    };
    let mut meta = json!({});
    let settings = match app {
        AppType::Claude => {
            let auth_field = if scheme == Scheme::Bearer {
                "ANTHROPIC_AUTH_TOKEN"
            } else {
                "ANTHROPIC_API_KEY"
            };
            let mut env =
                json!({"ANTHROPIC_BASE_URL": edit.base_url, "ANTHROPIC_MODEL": edit.default_model});
            env[auth_field] = json!(key);
            for (tier, field) in TIERS {
                if let Some(model) = edit.tiers.get(tier) {
                    env[field] = json!(model);
                }
            }
            meta["apiFormat"] = json!(api_format);
            meta["stackModels"] = json!(models
                .iter()
                .map(|model| {
                    let mut entry = json!({"model": model.id, "oneM": model.one_m});
                    add_name(&mut entry, "displayName", model);
                    entry
                })
                .collect::<Vec<_>>());
            if !source.headers.is_empty() {
                meta["localProxyRequestOverrides"] = json!({"headers": source.headers});
            }
            json!({"env": env})
        }
        AppType::Codex => {
            // The provider table key is independent from the database row ID and must not be reserved.
            let mut provider = toml::Table::new();
            provider.insert("name".into(), "CC Switch".into());
            provider.insert("base_url".into(), edit.base_url.clone().into());
            provider.insert("wire_api".into(), "responses".into());
            if !source.headers.is_empty() {
                provider.insert(
                    "http_headers".into(),
                    toml::Value::Table(
                        source
                            .headers
                            .iter()
                            .map(|(name, value)| (name.clone(), toml::Value::String(value.clone())))
                            .collect(),
                    ),
                );
            }
            let auth = if needs_proxy {
                json!({"OPENAI_API_KEY": key})
            } else {
                provider.insert("experimental_bearer_token".into(), key.clone().into());
                json!({})
            };
            let providers =
                toml::Table::from_iter([("cc_switch".into(), toml::Value::Table(provider))]);
            let config = toml::Table::from_iter([
                ("model_provider".into(), "cc_switch".into()),
                ("model".into(), edit.default_model.clone().into()),
                ("model_providers".into(), toml::Value::Table(providers)),
            ]);
            let config = toml::to_string(&config).map_err(|_| "无法生成目标 Codex TOML")?;
            meta["apiFormat"] = json!(api_format);
            if scheme == Scheme::AnthropicKey {
                meta["apiKeyField"] = json!("ANTHROPIC_API_KEY");
            }
            let catalog: Vec<_> = models
                .iter()
                .map(|model| {
                    let mut entry = json!({"model": model.id});
                    add_name(&mut entry, "displayName", model);
                    if let Some(window) = model.context_window {
                        entry["contextWindow"] = json!(window);
                    }
                    entry
                })
                .collect();
            json!({"auth": auth, "config": config, "modelCatalog": {"models": catalog}})
        }
        AppType::Pi => {
            let mut settings =
                json!({"baseUrl": edit.base_url, "api": pi_api(protocol), "apiKey": key});
            if scheme == Scheme::Bearer
                && matches!(
                    protocol,
                    ApiProtocol::AnthropicMessages | ApiProtocol::GeminiNative
                )
            {
                settings["authHeader"] = json!(true);
            }
            if !source.headers.is_empty() {
                settings["headers"] = json!(source.headers);
            }
            settings["models"] = json!(models
                .iter()
                .map(|model| {
                    let mut entry = json!({"id": model.id});
                    add_name(&mut entry, "name", model);
                    if let Some(window) = model.context_window {
                        entry["contextWindow"] = json!(window);
                    }
                    if let Some(max_tokens) = model.max_tokens {
                        entry["maxTokens"] = json!(max_tokens);
                    }
                    entry
                })
                .collect::<Vec<_>>());
            settings
        }
    };
    if edit.full_url && app != AppType::Pi {
        meta["isFullUrl"] = json!(true);
    }
    if edit.copy_usage {
        if let Some(usage) = &source.usage {
            meta["usage_script"] = usage.clone();
        }
    }
    Ok((settings, meta))
}

fn add_name(entry: &mut Value, field: &str, model: &CopyModel) {
    if let Some(name) = &model.display_name {
        entry[field] = json!(name);
    }
}

struct ModelSelection {
    models: Vec<String>,
    unknown: bool,
    deduplicated: bool,
    truncated: bool,
}

fn select_models(
    available: &[String],
    chosen: &[String],
    default: &str,
    limit: Option<usize>,
) -> ModelSelection {
    let requested: HashSet<&str> = chosen.iter().map(String::as_str).collect();
    let mut models: Vec<_> = available
        .iter()
        .filter(|m| requested.contains(m.as_str()))
        .cloned()
        .collect();
    let unknown = models.len() < requested.len();
    let truncated = limit.is_some_and(|limit| models.len() > limit);
    if let Some(limit) = limit.filter(|_| truncated) {
        let reserve_default = limit > 0 && models.iter().any(|m| m == default);
        let mut remaining = limit - usize::from(reserve_default);
        models.retain(|model| {
            if reserve_default && model == default {
                true
            } else if remaining > 0 {
                remaining -= 1;
                true
            } else {
                false
            }
        });
    }
    ModelSelection {
        models,
        unknown,
        deduplicated: requested.len() < chosen.len(),
        truncated,
    }
}

fn parse_protocol(protocol: &str) -> Option<ApiProtocol> {
    match protocol {
        "anthropic_messages" => Some(ApiProtocol::AnthropicMessages),
        "openai_chat" => Some(ApiProtocol::OpenAiChat),
        "openai_responses" => Some(ApiProtocol::OpenAiResponses),
        "gemini_native" => Some(ApiProtocol::GeminiNative),
        _ => None,
    }
}

fn pi_api(protocol: ApiProtocol) -> &'static str {
    match protocol {
        ApiProtocol::AnthropicMessages => "anthropic-messages",
        ApiProtocol::OpenAiChat => "openai-completions",
        ApiProtocol::OpenAiResponses => "openai-responses",
        ApiProtocol::GeminiNative => "google-generative-ai",
        ApiProtocol::BedrockConverseStream => "bedrock-converse-stream",
    }
}

fn nonempty_str(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn clean_url(raw: &str) -> Option<Url> {
    if raw.trim() != raw || raw.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    let (_, after_scheme) = raw.split_once("://")?;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn managed_endpoint(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "githubcopilot.com"
            || host.ends_with(".githubcopilot.com")
            || (host == "chatgpt.com" && url.path().starts_with("/backend-api/codex"))
    })
}

#[cfg(test)]
mod tests;
