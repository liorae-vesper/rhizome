CREATE TABLE activity_stock_links (
      stock_id TEXT NOT NULL, activity_id TEXT NOT NULL REFERENCES activities(id),
      PRIMARY KEY(stock_id, activity_id)
    ) WITHOUT ROWID;

CREATE TABLE audit_stock_links (
      stock_id TEXT NOT NULL, audit_sequence INTEGER NOT NULL REFERENCES audit_history(sequence),
      PRIMARY KEY(stock_id, audit_sequence)
    ) WITHOUT ROWID;

INSERT OR IGNORE INTO activity_stock_links (stock_id, activity_id)
      SELECT json_extract(input.value, '$.stock.stockId'), a.id
      FROM activities a, json_each(a.journal, '$.inputs') input
      WHERE json_type(input.value, '$.stock.stockId') = 'text';

INSERT OR IGNORE INTO audit_stock_links (stock_id, audit_sequence)
      SELECT json_extract(input.value, '$.stock.stockId'), h.sequence
      FROM audit_history h, json_each(json_extract(h.before_json, '$.journal'), '$.inputs') input
      WHERE h.entity_table = 'activities' AND h.operation = 'update'
        AND json_type(input.value, '$.stock.stockId') = 'text';

CREATE TRIGGER activity_stock_links_insert AFTER INSERT ON activities
      WHEN new.journal IS NOT NULL
      BEGIN
        INSERT OR IGNORE INTO activity_stock_links (stock_id, activity_id)
        SELECT json_extract(input.value, '$.stock.stockId'), new.id
        FROM json_each(new.journal, '$.inputs') input
        WHERE json_type(input.value, '$.stock.stockId') = 'text';
      END;

CREATE TRIGGER audit_stock_links_insert AFTER INSERT ON audit_history
      WHEN new.entity_table = 'activities' AND new.operation = 'update' AND new.before_json IS NOT NULL
      BEGIN
        INSERT OR IGNORE INTO audit_stock_links (stock_id, audit_sequence)
        SELECT json_extract(input.value, '$.stock.stockId'), new.sequence
        FROM json_each(json_extract(new.before_json, '$.journal'), '$.inputs') input
        WHERE json_type(input.value, '$.stock.stockId') = 'text';
      END;
