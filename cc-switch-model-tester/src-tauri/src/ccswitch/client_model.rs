//! 客户端模型 ID 使用 CC Switch 写入的聚合 key，避免从显示名猜测。

use std::path::Path;

use serde_json::Value;

use crate::domain::AppType;

pub fn read_live_state(db_path: &Path) -> Value {
    db_path
        .parent()
        .and_then(|dir| std::fs::read(dir.join("live-state.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn client_model(
    state: &Value,
    app: AppType,
    provider_id: &str,
    model: &str,
    markers: &[String],
) -> Option<String> {
    if app == AppType::Pi {
        return Some(format!("{provider_id}/{model}"));
    }

    let client = &state["apps"][app.as_str()];
    let stack = &client["stack"];
    let one_m = app == AppType::Claude && markers.iter().any(|mark| mark.eq_ignore_ascii_case("1m"));
    let marker = if one_m { "[1m]" } else { "" };
    if client["mode"] != "proxy" || stack["enabled"] != true {
        return Some(format!("{model}{marker}"));
    }

    if !stack["members"].as_array()?.iter().any(|id| id == provider_id) {
        return None;
    }
    let (key, _) = stack["keys"].as_object()?.iter().find(|(_, id)| *id == provider_id)?;
    match app {
        AppType::Claude => Some(format!("ccs-claude-{key}--{model}{marker}")),
        AppType::Codex => Some(format!("ccs-{key}/{model}")),
        AppType::Pi => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_actual_stack_key_and_preserves_one_m() {
        let claude = |state: &Value, id: &str| client_model(state, AppType::Claude, id, "team/model", &["1M".into()]);
        let state = json!({"apps":{"claude":{"mode":"proxy","stack":{
            "enabled":true,"members":["id"],"keys":{"stored-key-2":"id","former":"removed"}
        }}}});
        assert_eq!(claude(&state, "id").as_deref(), Some("ccs-claude-stored-key-2--team/model[1m]"));
        assert_eq!(claude(&state, "removed"), None);
        assert_eq!(claude(&Value::Null, "id").as_deref(), Some("team/model[1m]"));

        let mut direct = state;
        direct["apps"]["claude"]["mode"] = json!("direct");
        assert_eq!(claude(&direct, "id").as_deref(), Some("team/model[1m]"));
        assert_eq!(client_model(&direct, AppType::Pi, "native-key", "team/model", &[]).as_deref(), Some("native-key/team/model"));
    }
}
