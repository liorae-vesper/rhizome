CREATE TABLE invitations (
        id TEXT PRIMARY KEY,
        token_hash TEXT NOT NULL UNIQUE,
        email TEXT NOT NULL,
        name TEXT NOT NULL,
        farm_id TEXT NOT NULL REFERENCES farms(id) ON DELETE CASCADE,
        role TEXT NOT NULL CHECK (role IN ('Owner', 'Editor', 'Viewer')),
        invited_by TEXT NOT NULL REFERENCES users(id),
        issued_at TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        redeemed_at TEXT,
        revoked_at TEXT
      );

CREATE INDEX invitations_farm_idx ON invitations(farm_id, email);
