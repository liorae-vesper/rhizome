CREATE TABLE activity_corrections (
        id TEXT PRIMARY KEY, original_id TEXT NOT NULL UNIQUE REFERENCES activities(id),
        replacement_id TEXT UNIQUE REFERENCES activities(id), reason TEXT NOT NULL CHECK(length(trim(reason)) > 0),
        actor TEXT NOT NULL, recorded_at TEXT NOT NULL
      );

CREATE TRIGGER activity_corrections_no_update BEFORE UPDATE ON activity_corrections BEGIN SELECT RAISE(ABORT, 'corrections are immutable'); END;

CREATE TRIGGER activity_corrections_no_delete BEFORE DELETE ON activity_corrections BEGIN SELECT RAISE(ABORT, 'corrections are immutable'); END;
