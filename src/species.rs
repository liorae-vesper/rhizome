//! Farm-scoped crop species.

use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  names::bounded_name,
  storage::read_uuid_v7,
};

/// Validated common and scientific names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeciesNames {
  /// The trimmed common name containing 1–100 UTF-16 code units.
  common: String,
  /// The trimmed scientific name containing 1–100 UTF-16 code units.
  scientific: String,
}

impl SpeciesNames {
  /// Trims both names and requires 1–100 UTF-16 code units each.
  pub fn new(common: &str, scientific: &str) -> Option<Self> {
    Some(Self {
      common: bounded_name(common)?,
      scientific: bounded_name(scientific)?,
    })
  }

  /// Returns the common and scientific names, in that order.
  pub fn names(&self) -> (&str, &str) {
    (&self.common, &self.scientific)
  }
}

/// A snapshot of a crop species.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Species {
  /// The species identifier.
  pub id: Uuid,
  /// Its names at the time of the read.
  pub names: SpeciesNames,
}

/// A species operation failure.
#[derive(Debug, thiserror::Error)]
pub enum SpeciesError {
  /// The species is absent from the farm.
  #[error("species not found")]
  NotFound,
  /// More than one farm is associated with the species.
  #[error("shared species cannot be changed")]
  Shared,
  /// The supplied view no longer matches the record.
  #[error("species snapshot is stale")]
  Conflict,
  /// An active cycle references the species.
  #[error("species has dependent cycles")]
  HasDependents,
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// Storage failed or contained an invalid row.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Creates a species and associates it with the farm.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn register_species(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    names: SpeciesNames,
  ) -> Result<Species, SpeciesError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
            let id = Uuid::now_v7();
            let key = id.to_string();
            tx.execute(
                "INSERT INTO species (id, common_name, scientific_name) VALUES (?1, ?2, ?3)",
                params![key, names.common, names.scientific],
            )?;
            tx.execute(
                "INSERT INTO farm_species (farm_id, species_id) VALUES (?1, ?2)",
                params![farm.to_string(), key],
            )?;
            Ok(Species { id, names })
        })
  }

  /// Reads a species associated with the farm.
  ///
  /// # Errors
  ///
  /// Returns an error if the species is absent or authorization or storage fails.
  pub fn get_species(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Species, SpeciesError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists the farm's species in common-name and ID order.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn list_species(
    &mut self,
    actor: Uuid,
    farm: Uuid,
  ) -> Result<Vec<Species>, SpeciesError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
            let mut query = tx.prepare(
                "SELECT s.id, s.common_name, s.scientific_name FROM farm_species f
                 JOIN species s ON s.id = f.species_id WHERE f.farm_id = ?1 AND s.deleted = 0
                 ORDER BY s.common_name, s.id",
            )?;
            Ok(query
                .query_map([farm.to_string()], decode)?
                .collect::<rusqlite::Result<_>>()?)
        })
  }

  /// Updates a species exclusively associated with the farm using an expected snapshot.
  ///
  /// # Errors
  ///
  /// Returns an error if the species is missing, shared, stale, or authorization or storage fails.
  pub fn edit_species(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    expected: &Species,
    names: &SpeciesNames,
  ) -> Result<(), SpeciesError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
            let current = get(tx, farm, expected.id)?;
            ensure_exclusive(tx, farm, expected.id)?;
            if current != *expected {
                return Err(SpeciesError::Conflict);
            }
            tx.execute(
                "UPDATE species SET common_name = ?2, scientific_name = ?3 WHERE id = ?1",
                params![expected.id.to_string(), names.common, names.scientific],
            )?;
            Ok(())
        })
  }

  /// Soft-deletes an exclusively associated species with no active cycle references.
  ///
  /// # Errors
  ///
  /// Returns an error if the species is missing, shared, referenced, or authorization or storage fails.
  pub fn delete_species(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), SpeciesError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      get(tx, farm, id)?;
      ensure_exclusive(tx, farm, id)?;
      let affected = tx.execute(
        "UPDATE species SET deleted = 1 WHERE id = ?1 AND NOT EXISTS
                 (SELECT 1 FROM cycles WHERE species_id = ?1 AND deleted = 0)",
        [id.to_string()],
      )?;
      if affected == 0 {
        return Err(SpeciesError::HasDependents);
      }
      Ok(())
    })
  }
}

/// Reads a live species linked to the requested farm or returns a missing-species error.
fn get(
  connection: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Species, SpeciesError> {
  connection.query_row(
        "SELECT s.id, s.common_name, s.scientific_name FROM farm_species f
         JOIN species s ON s.id = f.species_id WHERE f.farm_id = ?1 AND s.id = ?2 AND s.deleted = 0",
        params![farm.to_string(), id.to_string()], decode,
    ).optional()?.ok_or(SpeciesError::NotFound)
}

/// Rejects changes when another farm also has an association with the species.
fn ensure_exclusive(
  connection: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<(), SpeciesError> {
  if connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM farm_species WHERE species_id = ?1 AND farm_id <> ?2)",
        params![id.to_string(), farm.to_string()],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(SpeciesError::Shared);
    }
  Ok(())
}

/// Validates a stored species identifier and its common and scientific names.
fn decode(row: &Row<'_>) -> rusqlite::Result<Species> {
  let id = read_uuid_v7(row, 0)?;
  let names =
    SpeciesNames::new(&row.get::<_, String>(1)?, &row.get::<_, String>(2)?)
      .ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(
          1,
          "species names".to_owned(),
          rusqlite::types::Type::Text,
        )
      })?;
  Ok(Species { id, names })
}
