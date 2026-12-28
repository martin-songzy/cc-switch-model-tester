use super::*;

fn parse(app: AppType, settings: Value, meta: Value) -> CopySource {
    CopySource::parse(app, &settings.to_string(), &meta.to_string()).expect("synthetic source")
}

fn preview(source: &CopySource, app: AppType, edit: Option<Edit>) -> Generated {
    convert_to(source, &[], app, "copy-id".into(), "Copy".into(), edit)
}

fn pi_source(api: &str, headers: Value) -> CopySource {
    parse(
        AppType::Pi,
        json!({
            "baseUrl": "https://fixture.test/v1",
            "api": api,
            "apiKey": "fixture-literal-key",
            "headers": headers,
            "models": [{"id": "model-a", "name": "A", "contextWindow": 64000}, {"id": "model-b"}]
        }),
        json!({}),
    )
}

fn claude_source(meta: Value) -> CopySource {
    parse(
        AppType::Claude,
        json!({"env": {
            "ANTHROPIC_BASE_URL": "https://fixture.test/v1",
            "ANTHROPIC_AUTH_TOKEN": "fixture-fallback-key",
            "ANTHROPIC_MODEL": "model-b[1M]",
            "ANTHROPIC_DEFAULT_FABLE_MODEL": "removed-model"
        }}),
        meta,
    )
}

#[test]
fn claude_stack_models_keep_default_and_codex_uses_explicit_x_api_key_once() {
    let source = claude_source(json!({
        "stackModels": [{"model": "model-a"}, {"model": "model-b[1M]"}, {"model": "model-b"}],
        "localProxyRequestOverrides": {"headers": {
            "X-API-Key": "fixture-explicit-key", "X-Client": "fixture-client"
        }}
    }));
    let generated = preview(&source, AppType::Codex, None);
    assert!(
        generated.view.errors.is_empty(),
        "{:?}",
        generated.view.errors
    );
    assert_eq!(generated.view.available_models, ["model-a", "model-b"]);
    assert_eq!(generated.view.edit.default_model, "model-b");
    assert_eq!(generated.view.max_models, None);
    assert!(generated.view.needs_proxy);
    assert_eq!(generated.meta["apiFormat"], "anthropic");
    assert_eq!(generated.meta["apiKeyField"], "ANTHROPIC_API_KEY");
    assert_eq!(
        generated.settings["auth"]["OPENAI_API_KEY"],
        "fixture-explicit-key"
    );
    let config: toml::Value =
        toml::from_str(generated.settings["config"].as_str().unwrap()).unwrap();
    let provider = &config["model_providers"]["cc_switch"];
    assert_eq!(config["model"].as_str(), Some("model-b"));
    assert_eq!(
        provider["http_headers"]["x-client"].as_str(),
        Some("fixture-client")
    );
    assert!(provider["http_headers"].get("x-api-key").is_none());
    assert!(provider.get("experimental_bearer_token").is_none());
    let stored = generated.settings.to_string();
    assert_eq!(stored.matches("fixture-explicit-key").count(), 1);
    assert!(!stored.contains("fixture-fallback-key"));
}

#[test]
fn codex_inline_default_is_preserved_and_claude_writes_all_tiers() {
    let source = parse(
        AppType::Codex,
        json!({
            "auth": {"OPENAI_API_KEY": "fixture-key"},
            "config": "model_provider = 'fixture'\nmodel = 'model-b'\nmodel_catalog_json = 'unused-catalog.json'\n[model_providers.fixture]\nbase_url = 'https://fixture.test/v1'\nwire_api = 'responses'\n",
            "modelCatalog": {"models": [{"model": "model-a", "contextWindow": 64000}]}
        }),
        json!({}),
    );
    let initial = preview(&source, AppType::Claude, None);
    assert!(initial.view.errors.is_empty());
    assert!(initial.view.needs_proxy);
    assert_eq!(initial.view.edit.models, ["model-a", "model-b"]);
    assert_eq!(initial.settings["env"]["ANTHROPIC_MODEL"], "model-b");
    assert_eq!(
        initial.settings["env"]["ANTHROPIC_DEFAULT_FABLE_MODEL"],
        "model-b"
    );
    assert_eq!(initial.meta["stackModels"][0]["model"], "model-a");
    let mut edit = initial.view.edit;
    edit.tiers.insert("haiku".into(), "model-a".into());
    let updated = preview(&source, AppType::Claude, Some(edit));
    assert!(updated.view.errors.is_empty());
    assert_eq!(
        updated.settings["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"],
        "model-a"
    );
    assert_eq!(
        updated.settings["env"]["ANTHROPIC_AUTH_TOKEN"],
        "fixture-key"
    );
}

#[test]
fn gemini_to_codex_requires_protocol_selection_but_does_not_rewrite_explicit_auth() {
    let source = pi_source("google-generative-ai", json!({}));
    let initial = preview(&source, AppType::Codex, None);
    assert!(!initial.view.errors.is_empty());
    assert!(initial.settings.is_null());
    let mut edit = initial.view.edit;
    edit.protocol = "openai_responses".into();
    edit.base_url = "https://fixture.test/compatible".into();
    let generated = preview(&source, AppType::Codex, Some(edit));
    assert!(generated.view.errors.is_empty());
    assert!(!generated.view.needs_proxy);
    assert_eq!(
        generated.settings["modelCatalog"]["models"][0]["contextWindow"],
        64000
    );
    assert!(generated.settings["modelCatalog"]["models"][1]
        .get("contextWindow")
        .is_none());
    assert_eq!(generated.settings["auth"], json!({}));
    let config: toml::Value =
        toml::from_str(generated.settings["config"].as_str().unwrap()).unwrap();
    assert_eq!(
        config["model_providers"]["cc_switch"]["experimental_bearer_token"].as_str(),
        Some("fixture-literal-key")
    );

    let explicit = pi_source(
        "google-generative-ai",
        json!({"x-goog-api-key": "fixture-explicit-key"}),
    );
    let blocked = preview(&explicit, AppType::Codex, Some(generated.view.edit));
    assert!(!blocked.view.errors.is_empty());
    assert!(blocked.settings.is_null());
}

#[test]
fn pi_uses_bearer_for_anthropic_only_once_and_does_not_copy_full_url_or_live_flags() {
    let source = claude_source(json!({
        "isFullUrl": true,
        "stackModels": [{"model": "model-b", "oneM": true}],
        "localProxyRequestOverrides": {"headers": {"Authorization": "bEaReR fixture-explicit-key"}}
    }));
    let full = preview(&source, AppType::Pi, None);
    assert!(!full.view.errors.is_empty());
    assert!(!full.view.needs_proxy);
    assert!(full.settings.is_null());
    let mut edit = full.view.edit;
    edit.full_url = false;
    let generated = preview(&source, AppType::Pi, Some(edit));
    assert!(generated.view.errors.is_empty());
    assert_eq!(generated.settings["authHeader"], true);
    assert_eq!(generated.settings["apiKey"], "fixture-explicit-key");
    assert!(generated.settings.get("headers").is_none());
    assert_eq!(generated.settings["models"][0]["id"], "model-b");
    assert!(generated.settings["models"][0].get("maxTokens").is_none());
    assert!(generated.meta.get("isFullUrl").is_none());
    assert!(generated.meta.get("liveConfigManaged").is_none());
    let proxied = preview(&source, AppType::Codex, None);
    assert!(proxied.view.needs_proxy);
    assert_eq!(proxied.meta["isFullUrl"], true);
}

#[test]
fn usage_is_copied_intact_only_for_a_valid_same_origin_edit() {
    let usage = json!({"enabled": true, "code": "fixture usage", "timeout": 15, "nested": {"arbitrary": [1, 2]}});
    let source = claude_source(json!({"usage_script": usage}));
    let endpoints = vec![
        "https://old.fixture.test/v1".to_owned(),
        "https://fixture.test/v1?secret=synthetic".to_owned(),
    ];
    let initial = convert_to(
        &source,
        &endpoints,
        AppType::Pi,
        "id".into(),
        "name".into(),
        None,
    );
    assert!(initial.view.has_usage && initial.view.edit.copy_usage);
    assert_eq!(initial.meta["usage_script"], usage);
    assert_eq!(initial.view.edit.endpoints, ["https://old.fixture.test/v1"]);
    let mut edit = initial.view.edit;
    edit.base_url = "https://fixture.test:443/new-path".into();
    edit.copy_usage = false;
    let opt_out = convert_to(
        &source,
        &endpoints,
        AppType::Pi,
        "id".into(),
        "name".into(),
        Some(edit),
    );
    assert!(opt_out.view.errors.is_empty());
    assert!(opt_out.view.has_usage && opt_out.meta.get("usage_script").is_none());
    let mut edit = opt_out.view.edit;
    edit.copy_usage = true;
    edit.base_url = "https://fixture-user:fixture-password@other.test/?secret=synthetic".into();
    edit.endpoints.push("https://new-origin.test/v1".into());
    let blocked = convert_to(
        &source,
        &endpoints,
        AppType::Pi,
        "id".into(),
        "name".into(),
        Some(edit),
    );
    assert_eq!(blocked.view.errors.len(), 2);
    assert!(blocked.view.edit.base_url.is_empty());
    assert_eq!(blocked.view.edit.endpoints, ["https://old.fixture.test/v1"]);
    assert!(blocked.settings.is_null() && blocked.meta.is_null());
}

#[test]
fn source_rejects_managed_bedrock_dynamic_and_conflicting_auth() {
    for (api, key, headers, meta) in [
        (
            "openai-completions",
            "fixture-key",
            json!({}),
            json!({"providerType": "github_copilot"}),
        ),
        (
            "bedrock-converse-stream",
            "fixture-key",
            json!({}),
            json!({}),
        ),
        (
            "openai-completions",
            "!fixture-command",
            json!({}),
            json!({}),
        ),
        (
            "openai-completions",
            "FIXTURE_ENV_KEY",
            json!({}),
            json!({}),
        ),
        (
            "openai-completions",
            "fixture-key",
            json!({"Authorization": "Bearer fixture-a", "authorization": "Bearer fixture-b"}),
            json!({}),
        ),
    ] {
        let settings = json!({"baseUrl": "https://fixture.test", "api": api, "apiKey": key, "headers": headers, "models": [{"id": "model-a"}]});
        assert!(CopySource::parse(AppType::Pi, &settings.to_string(), &meta.to_string()).is_err());
    }
}

#[test]
fn pi_model_routing_override_blocks_only_while_selected() {
    let source = parse(
        AppType::Pi,
        json!({
            "baseUrl": "https://fixture.test/v1", "api": "openai-completions", "apiKey": "fixture-key",
            "models": [{"id": "model-a"}, {"id": "model-b", "baseUrl": "https://other.test/v1"}]
        }),
        json!({}),
    );
    let initial = preview(&source, AppType::Claude, None);
    assert!(!initial.view.errors.is_empty());
    let mut edit = initial.view.edit;
    edit.models.retain(|m| m == "model-a");
    assert!(preview(&source, AppType::Claude, Some(edit))
        .view
        .errors
        .is_empty());
}

#[test]
fn truncation_keeps_default_and_source_order() {
    let available = ["a".into(), "b".into(), "c".into(), "d".into()];
    let requested = ["d".into(), "b".into(), "a".into(), "b".into()];
    let selection = select_models(&available, &requested, "d", Some(2));
    assert_eq!(selection.models, ["a", "d"]);
    assert!(selection.deduplicated && selection.truncated && !selection.unknown);
}

#[test]
fn clean_url_refuses_ambiguous_or_credential_bearing_urls() {
    for url in [
        "file:///fixture",
        "https:///fixture.test",
        "https://@fixture.test",
        "https://fixture.test\\path",
        "https://fixture.test/?",
        "https://fixture.test/#",
        "https://u:p@fixture.test",
    ] {
        assert!(clean_url(url).is_none());
    }
    assert!(clean_url("https://fixture.test/v1").is_some());
}
