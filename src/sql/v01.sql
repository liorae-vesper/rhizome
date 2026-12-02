CREATE TABLE IF NOT EXISTS farms (id TEXT PRIMARY KEY, name TEXT NOT NULL, location TEXT NOT NULL, total_area REAL NOT NULL, unit_of_area TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS plots (id TEXT PRIMARY KEY, farm_id TEXT NOT NULL REFERENCES farms(id), name TEXT NOT NULL, geometry TEXT NOT NULL, area REAL NOT NULL, unit_of_area TEXT NOT NULL, status TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS species (id TEXT PRIMARY KEY, common_name TEXT NOT NULL, scientific_name TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS cycles (id TEXT PRIMARY KEY, plot_id TEXT NOT NULL REFERENCES plots(id), species_id TEXT NOT NULL REFERENCES species(id), occupied_land TEXT NOT NULL, started_at TEXT, ended_at TEXT);

CREATE TABLE IF NOT EXISTS activities (id TEXT PRIMARY KEY, cycle_id TEXT NOT NULL REFERENCES cycles(id), event TEXT NOT NULL, occurred_at TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS harvests (id TEXT PRIMARY KEY, cycle_id TEXT NOT NULL REFERENCES cycles(id), amount REAL NOT NULL, unit_of_yield TEXT NOT NULL, harvested_at TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS stock_items (
      id TEXT PRIMARY KEY, farm_id TEXT NOT NULL REFERENCES farms(id), name TEXT NOT NULL,
      unit TEXT NOT NULL, kind TEXT NOT NULL, harvest_id TEXT REFERENCES harvests(id), capacity TEXT,
      CHECK ((kind = 'Input' AND harvest_id IS NULL AND capacity IS NULL) OR
             (kind = 'Harvest' AND harvest_id IS NOT NULL AND capacity IS NOT NULL))
    );

CREATE TABLE IF NOT EXISTS stock_balances (
      stock_id TEXT NOT NULL REFERENCES stock_items(id), location TEXT NOT NULL, quantity TEXT NOT NULL,
      PRIMARY KEY(stock_id, location)
    );

CREATE TABLE IF NOT EXISTS stock_receipt_origins (
      stock_id TEXT PRIMARY KEY REFERENCES stock_items(id), supplier TEXT, supplier_batch TEXT
    );

CREATE TABLE IF NOT EXISTS stock_movements (
      sequence INTEGER PRIMARY KEY AUTOINCREMENT, stock_id TEXT NOT NULL REFERENCES stock_items(id),
      kind TEXT NOT NULL, from_location TEXT, to_location TEXT, quantity TEXT NOT NULL,
      occurred_at TEXT NOT NULL, activity_id TEXT REFERENCES activities(id)
    );

CREATE TABLE IF NOT EXISTS harvest_lot_origins (
      stock_id TEXT PRIMARY KEY REFERENCES stock_items(id),
      cycle_id TEXT NOT NULL REFERENCES cycles(id), plot_id TEXT NOT NULL REFERENCES plots(id),
      species_id TEXT NOT NULL REFERENCES species(id)
    );

INSERT OR IGNORE INTO harvest_lot_origins (stock_id, cycle_id, plot_id, species_id)
      SELECT s.id, c.id, c.plot_id, c.species_id FROM stock_items s
      JOIN harvests h ON h.id = s.harvest_id JOIN cycles c ON c.id = h.cycle_id
      WHERE s.kind = 'Harvest';

CREATE INDEX IF NOT EXISTS stock_items_farm_idx ON stock_items(farm_id, id);

CREATE INDEX IF NOT EXISTS stock_items_harvest_idx ON stock_items(harvest_id, id);

CREATE INDEX IF NOT EXISTS stock_movements_stock_idx ON stock_movements(stock_id, sequence);
