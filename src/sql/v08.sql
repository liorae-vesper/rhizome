CREATE TABLE farm_species (
        farm_id TEXT NOT NULL REFERENCES farms(id), species_id TEXT NOT NULL REFERENCES species(id),
        PRIMARY KEY(farm_id, species_id)
      ) WITHOUT ROWID;

INSERT OR IGNORE INTO farm_species (farm_id, species_id)
        SELECT p.farm_id, c.species_id FROM cycles c JOIN plots p ON p.id = c.plot_id;

INSERT OR IGNORE INTO farm_species (farm_id, species_id)
        SELECT f.id, s.id FROM farms f CROSS JOIN species s WHERE (SELECT COUNT(*) FROM farms) = 1;

CREATE TRIGGER farm_species_cycle_insert AFTER INSERT ON cycles
        BEGIN INSERT OR IGNORE INTO farm_species (farm_id, species_id)
        SELECT farm_id, new.species_id FROM plots WHERE id = new.plot_id; END;

CREATE TRIGGER farm_species_cycle_update AFTER UPDATE OF species_id ON cycles
        BEGIN INSERT OR IGNORE INTO farm_species (farm_id, species_id)
        SELECT farm_id, new.species_id FROM plots WHERE id = new.plot_id; END;
