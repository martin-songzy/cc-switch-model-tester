//! 单个供应商的跨客户端复制。预览不持有数据库锁，也不缓存任何认证值；
//! 确认时在写锁内重新生成目标，禁止把前端传入的原始 JSON 当作供应商写入。
mod conversion;
mod database;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use crate::{
    ccswitch::db::{open_read_only, ProviderRowFull},
    domain::{AppType, ProviderStatus},
    error::{AppError, AppErrorKind},
    parser, resolve_source_path, AppState,
};

struct Source {
    row: ProviderRowFull,
    endpoints: Vec<String>,
    schema: i32,
    notes: Option<String>,
    icon: Option<String>,
    icon_color: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Edit {
    id: String,
    name: String,
    base_url: String,
    protocol: String,
    models: Vec<String>,
    default_model: String,
    endpoints: Vec<String>,
    copy_usage: bool,
    full_url: bool,
    tiers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Input {
    source_app: AppType,
    source_id: String,
    revision: Option<String>,
    targets: Vec<Destination>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    app: AppType,
    edit: Option<Edit>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    app: AppType,
    edit: Edit,
    available_models: Vec<String>,
    max_models: Option<usize>,
    auth_hint: String,
    has_usage: bool,
    needs_proxy: bool,
    changes: Vec<String>,
    warnings: Vec<String>,
    errors: Vec<String>,
}

// 绝不序列化：包含目标凭据、私有头及脚本。
struct Generated {
    view: Target,
    settings: Value,
    meta: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    revision: String,
    preview_id: Option<String>,
    targets: Vec<Target>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    backup_path: String,
    warning: Option<String>,
}

struct Plan {
    id: String,
    created: Instant,
    input: Input,
}

#[derive(Default)]
pub(crate) struct Plans(Mutex<VecDeque<Plan>>);

fn invalid(reason: &str) -> AppError {
    AppError::new(AppErrorKind::Validation, reason)
}

impl Plans {
    fn preview(&self, path: &Path, mut input: Input) -> Result<Preview, AppError> {
        let mut conn = open_read_only(path)?;
        let tx = conn.transaction()?;
        let (_, generated, revision) = prepare(&tx, path, &input)?;
        let targets: Vec<_> = generated.into_iter().map(|g| g.view).collect();
        let mut preview_id = None;
        if targets.iter().all(|t| t.errors.is_empty()) {
            input.revision = Some(revision.clone());
            for (dest, target) in input.targets.iter_mut().zip(&targets) {
                dest.edit = Some(target.edit.clone());
            }
            let id = format!("{:032x}", rand::random::<u128>());
            let mut plans = self.0.lock().map_err(|_| invalid("预览缓存不可用"))?;
            // 允许快速编辑产生的异步预览乱序到达，限制缓存大小。
            if plans.len() >= 8 {
                plans.pop_front();
            }
            plans.push_back(Plan {
                id: id.clone(),
                created: Instant::now(),
                input,
            });
            preview_id = Some(id);
        }
        Ok(Preview {
            revision,
            preview_id,
            targets,
        })
    }

    fn take(&self, id: &str) -> Result<Input, AppError> {
        let mut plans = self.0.lock().map_err(|_| invalid("预览缓存不可用"))?;
        let plan = plans
            .iter()
            .position(|p| p.id == id)
            .and_then(|i| plans.remove(i))
            .filter(|p| p.created.elapsed() < Duration::from_secs(600))
            .ok_or_else(|| invalid("预览已失效或已使用，请重新预览"))?;
        Ok(plan.input)
    }
}

#[tauri::command]
pub(crate) fn preview_provider_copy(
    input: Input,
    state: State<'_, AppState>,
    plans: State<'_, Plans>,
) -> Result<Preview, AppError> {
    plans.preview(&resolve_source_path(&state)?, input)
}

#[tauri::command]
pub(crate) async fn commit_provider_copy(
    preview_id: String,
    state: State<'_, AppState>,
    plans: State<'_, Plans>,
) -> Result<Receipt, AppError> {
    let input = plans.take(&preview_id)?;
    let path = resolve_source_path(&state)?;
    tauri::async_runtime::spawn_blocking(move || database::commit(&path, input))
        .await
        .map_err(|_| invalid("写入任务异常中断，请重新加载并核对目录"))?
}

fn prepare(
    conn: &Connection,
    path: &Path,
    input: &Input,
) -> Result<(Source, Vec<Generated>, String), AppError> {
    let mut seen = HashSet::new();
    if !(1..=2).contains(&input.targets.len())
        || input
            .targets
            .iter()
            .any(|d| d.app == input.source_app || !seen.insert(d.app))
    {
        return Err(invalid("请选择一个或两个不重复的其他客户端"));
    }
    let (source, revision) = database::source(conn, path, input.source_app, &input.source_id)?;
    let row = &source.row;
    if input.revision.as_ref().is_some_and(|r| r != &revision) {
        return Err(invalid("数据源、供应商或候选端点已改变，请关闭后重新预览"));
    }
    let mut generated = Vec::new();
    for dest in &input.targets {
        let (ids, names) = database::existing(conn, dest.app)?;
        let id = suggest(&ids, &row.id, true);
        let name = suggest(&names, &row.name, false);
        let mut g = conversion::convert(&source, dest.app, id, name, dest.edit.clone())?;
        let t = &mut g.view;
        let edit = &t.edit;
        if edit.id.is_empty()
            || edit
                .id
                .chars()
                .any(|c| !(c.is_alphanumeric() || "-_.".contains(c)))
            || matches!(
                edit.id.as_str(),
                "." | ".." | "__proto__" | "constructor" | "prototype"
            )
        {
            t.errors
                .push("ID 只能包含文字、数字、连字符、下划线和点，且不可使用保留名称".into());
        } else if ids.contains(&edit.id.to_lowercase()) {
            t.errors.push("目标 ID 已存在，请修改".into());
        } else if edit.id != row.id && ids.contains(&row.id.to_lowercase()) {
            t.changes.push("转换：原 ID 已被占用，新 ID 可修改".into());
        }
        if edit.name.trim().is_empty()
            || edit.name.trim() != edit.name
            || edit.name.chars().any(char::is_control)
        {
            t.errors.push("名称不能为空或含首尾空白、控制字符".into());
        } else if names.contains(&edit.name.to_lowercase()) {
            t.errors.push("目标名称已存在，请修改".into());
        } else if edit.name != row.name && names.contains(&row.name.to_lowercase()) {
            t.changes.push("转换：原名称已被占用，新名称可修改".into());
        }
        if row.website_url.is_some()
            || row.category.is_some()
            || source.notes.is_some()
            || source.icon.is_some()
            || source.icon_color.is_some()
        {
            t.changes
                .push("转换：沿用来源已有的网站、分类、备注及图标".into());
        }
        if dest.app == AppType::Pi {
            t.warnings.push(
                "请确认此 ID 未被 Pi 内置或仅本地的供应商占用；本次只检查 CC Switch 数据库".into(),
            );
        }
        if t.errors.is_empty() {
            // 在新建前用 tester 实际使用的目标解析器再验证一次，不发送任何请求。
            let snap = parser::parse_provider(
                dest.app,
                &edit.id,
                &edit.name,
                &g.settings.to_string(),
                &g.meta.to_string(),
                vec![],
            );
            if snap.status != ProviderStatus::Ready
                || snap.protocol.db_str() != edit.protocol
                || snap.endpoint != edit.base_url
                || !snap.models.iter().map(|m| &m.model_id).eq(&edit.models)
            {
                t.errors
                    .push("生成的配置无法完整还原端点、协议或模型，请核对选择".into());
            }
        }
        generated.push(g);
    }
    Ok((source, generated, revision))
}

fn suggest(used: &HashSet<String>, original: &str, id: bool) -> String {
    let mut candidate = original.to_owned();
    let mut n = 1;
    while used.contains(&candidate.to_lowercase()) {
        candidate = match (id, n) {
            (true, 1) => format!("{original}-copy"),
            (true, _) => format!("{original}-copy-{n}"),
            (false, 1) => format!("{original}（复制）"),
            (false, _) => format!("{original}（复制 {n}）"),
        };
        n += 1;
    }
    candidate
}
