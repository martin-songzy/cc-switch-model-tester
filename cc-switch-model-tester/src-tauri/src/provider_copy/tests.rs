//! Only synthetic SQLite databases in an isolated directory. No default DB discovery.
use super::*;
use rusqlite::params;
use serde_json::json;
use std::{fs, path::PathBuf};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp");
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.join(format!("copy-test-{:032x}", rand::random::<u128>()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> PathBuf {
        self.0.join("synthetic.db")
    }
    fn setup(&self) -> Connection {
        let db = Connection::open(self.path()).unwrap();
        db.execute_batch("PRAGMA user_version=31;
            CREATE TABLE providers (
                id TEXT NOT NULL, app_type TEXT NOT NULL, name TEXT NOT NULL,
                settings_config TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}',
                website_url TEXT, category TEXT, notes TEXT, icon TEXT, icon_color TEXT,
                created_at INTEGER, sort_index INTEGER, is_current INTEGER DEFAULT 0,
                in_failover_queue INTEGER DEFAULT 0, PRIMARY KEY(id,app_type));
            CREATE TABLE provider_endpoints (
                id INTEGER PRIMARY KEY, provider_id TEXT NOT NULL, app_type TEXT NOT NULL,
                url TEXT NOT NULL, added_at INTEGER, FOREIGN KEY(provider_id,app_type) REFERENCES providers(id,app_type));").unwrap();
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        let settings = json!({"env":{
            "ANTHROPIC_BASE_URL":"https://example.test/v1", "ANTHROPIC_AUTH_TOKEN":"synthetic-private-value",
            "ANTHROPIC_DEFAULT_OPUS_MODEL":"first", "ANTHROPIC_DEFAULT_SONNET_MODEL":"second"
        }});
        let meta = json!({"usage_script":{"enabled":true,"code":"synthetic-script","extra":[1,2]},
            "localProxyRequestOverrides":{"headers":{"X-Client":"synthetic-header"}}});
        db.execute("INSERT INTO providers(id,app_type,name,settings_config,meta,notes,category,website_url,icon,icon_color,is_current,in_failover_queue)
            VALUES ('sample','claude','Sample',?1,?2,'memo','custom','https://example.test','i','red',1,1)",
            params![settings.to_string(),meta.to_string()]).unwrap();
        db.execute_batch(
            "INSERT INTO provider_endpoints(provider_id,app_type,url,added_at)
            VALUES ('sample','claude','https://alt.example.test',7);",
        )
        .unwrap();
        db
    }
}

fn request() -> Input {
    serde_json::from_value(
        json!({"sourceId":"sample","sourceApp":"claude","revision":null,
        "targets":[{"app":"codex","edit":null},{"app":"pi","edit":null}]}),
    )
    .unwrap()
}

fn plan(f: &Fixture) -> Input {
    let plans = Plans::default();
    let p = plans.preview(&f.path(), request()).unwrap();
    let id = p.preview_id.unwrap();
    let input = plans.take(&id).unwrap();
    assert!(plans.take(&id).is_err());
    input
}

fn count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM providers", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn preview_contract_backup_includes_wal_and_insert_only_roundtrip_all_directions() {
    let f = Fixture::new();
    let db = f.setup();
    let plans = Plans::default();
    let p = plans.preview(&f.path(), request()).unwrap();
    assert_eq!(count(&db), 1);
    let public = serde_json::to_string(&p).unwrap();
    for hidden in [
        "synthetic-private-value",
        "synthetic-header",
        "synthetic-script",
        "settings_config",
        "ANTHROPIC_AUTH_TOKEN",
    ] {
        assert!(!public.contains(hidden));
    }
    assert!(public.contains("\"defaultModel\":\"second\""));
    let mut input = plans.take(&p.preview_id.unwrap()).unwrap();
    input.targets[0].edit.as_mut().unwrap().copy_usage = false;
    let updated = plans.preview(&f.path(), input).unwrap();
    let result =
        database::commit(&f.path(), plans.take(&updated.preview_id.unwrap()).unwrap()).unwrap();
    assert!(result.warning.is_none());
    let backup = open_read_only(Path::new(&result.backup_path)).unwrap();
    assert_eq!(count(&backup), 1);
    assert_eq!(count(&db), 3);
    assert_eq!(
        database::source(&db, &f.path(), AppType::Claude, "sample")
            .unwrap()
            .1,
        p.revision
    );
    let (old, _) = database::source(
        &backup,
        Path::new(&result.backup_path),
        AppType::Claude,
        "sample",
    )
    .unwrap();
    assert!(old.row.is_current && old.endpoints.len() == 1);
    for app in [AppType::Pi, AppType::Codex] {
        let (dst, _) = database::source(&db, &f.path(), app, "sample").unwrap();
        assert!(!dst.row.is_current);
        assert_eq!(dst.notes, old.notes);
        assert_eq!(dst.endpoints, old.endpoints);
        let meta: Value = serde_json::from_str(&dst.row.meta).unwrap();
        assert!(meta.get("liveConfigManaged").is_none());
        if app == AppType::Pi {
            assert_eq!(
                meta["usage_script"],
                serde_json::from_str::<Value>(&old.row.meta).unwrap()["usage_script"]
            );
            assert_eq!(
                serde_json::from_str::<Value>(&dst.row.settings_config).unwrap()["models"][0]["id"],
                "second"
            );
        } else {
            assert!(meta.get("usage_script").is_none());
        }
        let mut input = request();
        input.source_app = app;
        for dest in &mut input.targets {
            if dest.app == app {
                dest.app = AppType::Claude;
            }
        }
        let reverse = plans.preview(&f.path(), input).unwrap();
        for t in &reverse.targets {
            assert!(t.errors.is_empty(), "{:?}", t.errors);
            assert_eq!(t.edit.id, "sample-copy");
            assert_eq!(t.edit.name, "Sample（复制）");
        }
        assert!(reverse.preview_id.is_some());
    }
}

#[test]
fn rejects_stale_source_endpoints_schema_and_database_switch() {
    let f = Fixture::new();
    let db = f.setup();
    let other = Fixture::new();
    let _other_db = other.setup();
    assert!(database::commit(&other.path(), plan(&f)).is_err());
    for sql in [
        "UPDATE providers SET notes='different'",
        "UPDATE providers SET sort_index=1",
        "UPDATE provider_endpoints SET added_at=8",
        "UPDATE providers SET meta='{}'",
        "PRAGMA user_version=32",
    ] {
        let input = plan(&f);
        db.execute_batch(sql).unwrap();
        assert!(database::commit(&f.path(), input).is_err());
        assert_eq!(count(&db), 1);
    }
    assert!(Plans::default().preview(&f.path(), request()).is_err());
}

#[test]
fn edit_validation_conflicts_and_single_target() {
    let f = Fixture::new();
    let db = f.setup();
    let plans = Plans::default();
    let mut duplicate = request();
    duplicate.targets[1].app = AppType::Codex;
    assert!(plans.preview(&f.path(), duplicate).is_err());
    let mut edited = plan(&f);
    edited.targets[0].edit.as_mut().unwrap().id = "../bad".into();
    let p = plans.preview(&f.path(), edited).unwrap();
    assert!(p.preview_id.is_none() && !p.targets[0].errors.is_empty());
    let stale = plan(&f);
    db.execute_batch(
        "INSERT INTO providers(id,app_type,name,settings_config,is_current) VALUES
        ('sample','pi','Sample','{}',1), ('sample-copy','pi','Sample（复制）','{}',0)",
    )
    .unwrap();
    assert!(database::commit(&f.path(), stale).is_err());
    assert_eq!(count(&db), 3);
    let mut single = request();
    single.targets.remove(0);
    let p = plans.preview(&f.path(), single).unwrap();
    assert_eq!(p.targets[0].edit.id, "sample-copy-2");
    assert_eq!(p.targets[0].edit.name, "Sample（复制 2）");
    database::commit(&f.path(), plans.take(&p.preview_id.unwrap()).unwrap()).unwrap();
    assert_eq!(count(&db), 4);
    let current: i64 = db
        .query_row(
            "SELECT is_current FROM providers WHERE app_type='pi' AND id='sample'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(current, 1);
}

#[test]
fn backup_lock_and_second_insert_failures_never_partially_write() {
    let f = Fixture::new();
    let db = f.setup();
    assert!(
        database::commit_with_backup(&f.path(), plan(&f), |_| Err(invalid("backup failed")))
            .is_err()
    );
    assert_eq!(count(&db), 1);
    let locked = plan(&f);
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(database::commit(&f.path(), locked).is_err());
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(&db), 1);
    // Codex inserts first. The second target fails only when its endpoint is inserted.
    db.execute_batch("CREATE UNIQUE INDEX fail_last_endpoint ON provider_endpoints(url) WHERE app_type IN ('claude','pi')").unwrap();
    let err = database::commit(&f.path(), plan(&f)).err().unwrap();
    assert!(err.message.contains("回滚"));
    assert_eq!(count(&db), 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM provider_endpoints", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
