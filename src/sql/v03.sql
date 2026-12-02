CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, farm_id TEXT NOT NULL REFERENCES farms(id), title TEXT NOT NULL, due_at TEXT, assignee TEXT REFERENCES users(id), plot_id TEXT REFERENCES plots(id), cycle_id TEXT REFERENCES cycles(id), status TEXT NOT NULL, activity_id TEXT REFERENCES activities(id), deleted INTEGER NOT NULL DEFAULT 0);

CREATE INDEX IF NOT EXISTS tasks_farm_idx ON tasks(farm_id, id);
