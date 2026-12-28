//! 唯一可写入口。校验、备份、整批新增和回读均在同一写锁保护下进行。
use super::*;
use crate::ccswitch::db::{load_candidate_endpoints, read_schema_version};
use rusqlite::{
    backup::{Backup, StepResult},
    params, OpenFlags, TransactionBehavior,
};
use sha2::{Digest, Sha256};
use std::{fs::OpenOptions, path::PathBuf};

const VERIFIED_SCHEMA: i32 = 31;

fn hash_row(hash: &mut Sha256, row: &rusqlite::Row<'_>) -> rusqlite::Result<()> {
    use rusqlite::types::ValueRef;
    let columns = row
        .as_ref()
        .ok_or(rusqlite::Error::InvalidQuery)?
        .column_names();
    for (i, name) in columns.iter().enumerate() {
        let value = row.get_ref(i)?;
        hash.update(name.as_bytes());
        hash.update([0, value.data_type() as u8]);
        match value {
            ValueRef::Null => (),
            ValueRef::Integer(n) => hash.update(n.to_le_bytes()),
            ValueRef::Real(n) => hash.update(n.to_le_bytes()),
            ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                hash.update((bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            }
        }
    }
    Ok(())
}

pub(super) fn source(
    conn: &Connection,
    path: &Path,
    app: AppType,
    id: &str,
) -> Result<(Source, String), AppError> {
    let schema = read_schema_version(conn)?;
    if schema != VERIFIED_SCHEMA {
        return Err(AppError::new(AppErrorKind::CcSwitchDbUnsupportedVersion,
            format!("复制仅支持已核对写入结构的 CC Switch 4.0.52（schema 31），当前 schema {schema}；仍可只读测试")));
    }
    // 不允许视图或触发器使仅新增操作产生其它副作用。
    let valid: bool = conn.query_row("SELECT count(*)=2 AND sum(type='table')=2 FROM sqlite_schema
        WHERE tbl_name IN ('providers','provider_endpoints') AND type IN ('table','trigger','view')", [], |r| r.get(0))?;
    if !valid {
        return Err(invalid("供应商表结构异常或有额外触发器，已停止复制"));
    }
    let mut hash = Sha256::new();
    hash.update(path.canonicalize()?.as_os_str().as_encoded_bytes());
    hash.update(schema.to_le_bytes());
    let mut src = conn
        .query_row(
            "SELECT * FROM providers WHERE app_type=?1 AND id=?2",
            params![app.as_str(), id],
            |r| {
                hash_row(&mut hash, r)?;
                Ok(Source {
                    row: ProviderRowFull {
                        id: r.get("id")?,
                        app_type: r.get("app_type")?,
                        name: r.get("name")?,
                        category: r.get("category")?,
                        website_url: r.get("website_url")?,
                        settings_config: r.get("settings_config")?,
                        meta: r.get("meta")?,
                        is_current: r.get("is_current")?,
                        sort_index: r.get("sort_index")?,
                    },
                    notes: r.get("notes")?,
                    icon: r.get("icon")?,
                    icon_color: r.get("icon_color")?,
                    endpoints: vec![],
                    schema,
                })
            },
        )
        .map_err(|_| invalid("源供应商已不存在或格式不兼容，请重新加载"))?;
    let mut stmt = conn.prepare("SELECT * FROM provider_endpoints WHERE app_type=?1 AND provider_id=?2 ORDER BY added_at,id")?;
    let mut rows = stmt.query(params![app.as_str(), id])?;
    while let Some(r) = rows.next()? {
        hash_row(&mut hash, r)?;
        src.endpoints.push(r.get("url")?);
    }
    let revision = hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok((src, revision))
}

pub(super) fn existing(
    conn: &Connection,
    app: AppType,
) -> Result<(HashSet<String>, HashSet<String>), AppError> {
    let mut stmt = conn.prepare("SELECT id,name FROM providers WHERE app_type=?1")?;
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut rows = stmt.query([app.as_str()])?;
    while let Some(row) = rows.next()? {
        ids.insert(row.get::<_, String>(0)?.to_lowercase());
        names.insert(row.get::<_, String>(1)?.trim().to_lowercase());
    }
    Ok((ids, names))
}

// SQLite 不允许把正在写事务的连接当作备份源。用独立只读连接读取锁定时的
// 已提交快照（含 WAL）；先独占创建文件，永不覆盖现有备份。
fn backup(path: &Path) -> Result<PathBuf, AppError> {
    let dest = path.with_file_name(format!(
        "cc-switch-before-copy-{}-{:016x}.db",
        crate::chrono_like_ts(),
        rand::random::<u64>()
    ));
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(&dest)
        .map_err(|_| invalid("无法在数据库旁创建备份，未写入"))?;
    let copy = || -> Result<(), AppError> {
        let reader = open_read_only(path)?;
        let mut writer = Connection::open_with_flags(&dest, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        if !matches!(
            Backup::new(&reader, &mut writer)?.step(-1)?,
            StepResult::Done
        ) {
            return Err(invalid("备份未完成"));
        }
        let status: String = writer.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if status != "ok" || read_schema_version(&writer)? != VERIFIED_SCHEMA {
            return Err(invalid("备份校验失败"));
        }
        drop(writer);
        file.sync_all()?;
        Ok(())
    };
    if copy().is_err() {
        drop(file);
        let _ = std::fs::remove_file(&dest);
        return Err(invalid(
            "无法完成一致性备份或校验，未写入；请检查磁盘空间及权限",
        ));
    }
    Ok(dest)
}

fn insert(conn: &Connection, source: &Source, g: &Generated) -> rusqlite::Result<()> {
    let edit = &g.view.edit;
    let app = g.view.app.as_str();
    let now = crate::chrono_like_ts() as i64;
    conn.execute(
        "INSERT INTO providers (id,app_type,name,settings_config,meta,website_url,category,
        notes,icon,icon_color,created_at,is_current,in_failover_queue)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,0,0)",
        params![
            edit.id,
            app,
            edit.name,
            g.settings.to_string(),
            g.meta.to_string(),
            source.row.website_url,
            source.row.category,
            source.notes,
            source.icon,
            source.icon_color,
            now
        ],
    )?;
    for endpoint in &edit.endpoints {
        conn.execute("INSERT INTO provider_endpoints (provider_id,app_type,url,added_at) VALUES (?1,?2,?3,?4)",
            params![edit.id, app, endpoint, now])?;
    }
    Ok(())
}

fn verify(conn: &Connection, generated: &[Generated]) -> Result<(), AppError> {
    for g in generated {
        let edit = &g.view.edit;
        let app = g.view.app.as_str();
        let matches: bool = conn.query_row(
            "SELECT name=?3 AND settings_config=?4 AND meta=?5
            AND is_current=0 AND in_failover_queue=0 FROM providers WHERE id=?1 AND app_type=?2",
            params![
                edit.id,
                app,
                edit.name,
                g.settings.to_string(),
                g.meta.to_string()
            ],
            |r| r.get(0),
        )?;
        let endpoints = load_candidate_endpoints(conn, app)?
            .remove(&edit.id)
            .unwrap_or_default();
        if !matches || endpoints != edit.endpoints {
            return Err(invalid("目标记录与预览不符"));
        }
    }
    Ok(())
}

pub(super) fn commit(path: &Path, input: Input) -> Result<Receipt, AppError> {
    commit_with_backup(path, input, backup)
}

pub(super) fn commit_with_backup(
    path: &Path,
    input: Input,
    create_backup: fn(&Path) -> Result<PathBuf, AppError>,
) -> Result<Receipt, AppError> {
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|_| invalid("无法写入所选数据库，请检查权限"))?;
    conn.busy_timeout(Duration::ZERO)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "trusted_schema", false)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| invalid("无法取得数据库写锁，请关闭 CC Switch 后重试"))?;
    let (source, generated, _) = prepare(&tx, path, &input)?;
    if input.revision.is_none() || generated.iter().any(|g| !g.view.errors.is_empty()) {
        return Err(invalid("目标有冲突或不再兼容，未写入，请重新预览"));
    }
    let backup_path = create_backup(path)?;
    for g in &generated {
        insert(&tx, &source, g).map_err(|_| invalid("新增供应商或候选端点失败，整批回滚"))?;
    }
    verify(&tx, &generated).map_err(|_| invalid("写入校验失败，整批回滚"))?;
    tx.commit()
        .map_err(|_| invalid("事务提交失败，请重新加载并检查数据库"))?;
    drop(conn);
    // 提交后不能再回滚，独立回读失败只返回警告，避免误导用户重复提交。
    let warning = open_read_only(path)
        .and_then(|c| verify(&c, &generated))
        .err()
        .map(|_| "请在 CC Switch 中检查目标记录".into());
    Ok(Receipt {
        backup_path: backup_path.to_string_lossy().into_owned(),
        warning,
    })
}
