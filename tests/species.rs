//! Farm-scoped species persistence.

use rhizome::{
  Database,
  farm::{Area, FarmDetails, Position, UnitOfArea},
  species::{SpeciesError, SpeciesNames},
};

#[test]
fn scopes_species_and_prevents_editing_shared_rows() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("species.sqlite");
  let mut system = Database::open(&path).unwrap();
  system.initialize().unwrap();
  let owner = system.register_user("Alice").unwrap();
  let details = FarmDetails::new(
    "Farm",
    Position::new(0.0, 0.0, None).unwrap(),
    Area::new(1.0, UnitOfArea::Acres).unwrap(),
  )
  .unwrap();
  let home = system.register_farm(details.clone()).unwrap().id;
  let other = system.register_farm(details).unwrap().id;
  system.claim_farm(home, owner).unwrap();
  system.claim_farm(other, owner).unwrap();

  let mut db = Database::open_as(&path, &owner.to_string()).unwrap();
  let names = SpeciesNames::new(" Corn ", "Zea mays").unwrap();
  let species = db.register_species(owner, home, names.clone()).unwrap();
  assert_eq!(db.list_species(owner, home).unwrap(), vec![species.clone()]);
  assert!(matches!(
    db.get_species(owner, other, species.id),
    Err(SpeciesError::NotFound)
  ));

  let updated = SpeciesNames::new("Maize", "Zea mays").unwrap();
  db.edit_species(owner, home, &species, &updated).unwrap();
  assert!(matches!(
    db.edit_species(owner, home, &species, &names),
    Err(SpeciesError::Conflict)
  ));
  system
    .connection()
    .execute(
      "INSERT INTO farm_species VALUES (?1, ?2)",
      [other.to_string(), species.id.to_string()],
    )
    .unwrap();
  assert_eq!(
    db.get_species(owner, other, species.id).unwrap().names,
    updated
  );
  assert!(matches!(
    db.delete_species(owner, home, species.id),
    Err(SpeciesError::Shared)
  ));
}

#[test]
fn reports_invalid_stored_species_ids_as_conversion_failures() {
  let mut db =
    Database::open_as(":memory:", "01900000-0000-7000-8000-000000000001")
      .unwrap();
  db.initialize().unwrap();
  let owner =
    uuid::Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap();
  db.connection()
    .execute(
      "INSERT INTO users VALUES (?1, 'Owner')",
      [owner.to_string()],
    )
    .unwrap();
  let farm = db
    .register_farm(
      FarmDetails::new(
        "Farm",
        Position::new(0.0, 0.0, None).unwrap(),
        Area::new(1.0, UnitOfArea::Acres).unwrap(),
      )
      .unwrap(),
    )
    .unwrap()
    .id;
  db.connection()
    .execute(
      "INSERT INTO farm_memberships VALUES (?1, ?2, 'Owner')",
      [farm.to_string(), owner.to_string()],
    )
    .unwrap();

  for invalid in [
    "01900000-0000-4000-8000-000000000002",
    "01900000-0000-7000-0000-000000000002",
    "01900000000070008000000000000002",
  ] {
    db.connection().execute("INSERT INTO species (id, common_name, scientific_name) VALUES (?1, 'Corn', 'Zea mays')", [invalid]).unwrap();
    db.connection()
      .execute(
        "INSERT INTO farm_species VALUES (?1, ?2)",
        [farm.to_string(), invalid.to_owned()],
      )
      .unwrap();
    assert!(
      matches!(
        db.list_species(owner, farm),
        Err(SpeciesError::Storage(
          rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            _
          )
        ))
      ),
      "invalid stored ID: {invalid}"
    );
    db.connection()
      .execute("DELETE FROM farm_species WHERE species_id = ?1", [invalid])
      .unwrap();
  }
}
