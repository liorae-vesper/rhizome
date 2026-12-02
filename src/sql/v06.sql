CREATE TRIGGER IF NOT EXISTS activities_immutable_update BEFORE UPDATE ON activities BEGIN SELECT RAISE(ABORT, 'recorded activities are immutable'); END;

CREATE TRIGGER IF NOT EXISTS activities_immutable_delete BEFORE DELETE ON activities BEGIN SELECT RAISE(ABORT, 'recorded activities are immutable'); END;
