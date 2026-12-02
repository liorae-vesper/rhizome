ALTER TABLE cycles ADD COLUMN intercropping INTEGER NOT NULL DEFAULT 0 CHECK (intercropping IN (0, 1));
