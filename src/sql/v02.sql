CREATE TABLE IF NOT EXISTS users (id TEXT PRIMARY KEY, name TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS farm_memberships (farm_id TEXT NOT NULL REFERENCES farms(id), user_id TEXT NOT NULL REFERENCES users(id), role TEXT NOT NULL CHECK (role IN ('Owner','Editor','Viewer')), PRIMARY KEY(farm_id, user_id));

CREATE TABLE IF NOT EXISTS audit_history (sequence INTEGER PRIMARY KEY AUTOINCREMENT, entity_table TEXT NOT NULL, entity_id TEXT NOT NULL, operation TEXT NOT NULL, actor TEXT NOT NULL, occurred_at TEXT NOT NULL, before_json TEXT, after_json TEXT);

CREATE TRIGGER IF NOT EXISTS audit_history_no_update BEFORE UPDATE ON audit_history BEGIN SELECT RAISE(ABORT, 'audit history is immutable'); END;

CREATE TRIGGER IF NOT EXISTS audit_history_no_delete BEFORE DELETE ON audit_history BEGIN SELECT RAISE(ABORT, 'audit history is immutable'); END;
