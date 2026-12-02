//! Validated plot records and farm-scoped plot actions.

use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  farm::{Area, UnitOfArea},
  geometry::{Geometry, Polygon},
  names::bounded_name,
  storage::{decode_geometry, encode_geometry, invalid_column, read_uuid_v7},
};

/// Whether a plot is available for starting a crop cycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlotStatus {
  /// Crop cycles can start on this plot.
  Active,
  /// New cycles may be planned but cannot start.
  Resting,
}

impl PlotStatus {
  /// Returns the SQLite status label.
  fn as_str(self) -> &'static str {
    match self {
      Self::Active => "Active",
      Self::Resting => "Resting",
    }
  }
}

/// Editable values for a farm plot.
#[derive(Clone, Debug, PartialEq)]
pub struct PlotDetails {
  /// The normalized plot name.
  name: String,
  /// The polygon members of the plot boundary.
  boundary: Vec<Polygon>,
  /// The recorded area of the plot.
  area: Area,
  /// The current planting status.
  status: PlotStatus,
}

impl PlotDetails {
  /// Creates plot details if the trimmed name contains 1–100 UTF-16 code units.
  pub fn new(
    name: &str,
    boundary: Vec<Polygon>,
    area: Area,
    status: PlotStatus,
  ) -> Option<Self> {
    Some(Self {
      name: bounded_name(name)?,
      boundary,
      area,
      status,
    })
  }

  /// Returns the normalized name.
  pub fn name(&self) -> &str {
    &self.name
  }

  /// Returns the polygons that define the boundary.
  pub fn boundary(&self) -> &[Polygon] {
    &self.boundary
  }

  /// Returns the recorded area.
  pub fn area(&self) -> Area {
    self.area
  }

  /// Returns the planting status.
  pub fn status(&self) -> PlotStatus {
    self.status
  }
}

/// A persisted plot snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct Plot {
  /// The plot identifier.
  pub id: Uuid,
  /// The farm that owns the plot.
  pub farm: Uuid,
  /// The plot values at the time of the read.
  pub details: PlotDetails,
}

/// Plots in identifier order and the cursor for the next page.
pub type PlotPage = (Vec<Plot>, Option<Uuid>);

/// A plot action failure.
#[derive(Debug, thiserror::Error)]
pub enum PlotError {
  /// The plot is missing or belongs to another farm.
  #[error("plot not found")]
  NotFound,
  /// The expected plot snapshot is stale.
  #[error("plot snapshot is stale")]
  Conflict,
  /// The boundary or occupied land has invalid planar topology.
  #[error("invalid plot boundary or occupied land topology")]
  InvalidTopology,
  /// An unfinished crop cycle extends outside the proposed boundary.
  #[error("occupied land lies outside the plot boundary")]
  LandOutsideBoundary,
  /// A cycle or active task still references the plot.
  #[error("plot has dependent cycles or active tasks")]
  HasDependents,
  /// The requested page size is outside the allowed range.
  #[error("plot page size must be between 1 and 200")]
  InvalidPageSize,
  /// The actor lacks the required farm permission.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid stored data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Registers a plot under the authorized farm after validating its boundary.
  ///
  /// # Errors
  ///
  /// Returns an error if the boundary is invalid or authorization or storage fails.
  pub fn register_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    details: PlotDetails,
  ) -> Result<Plot, PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let boundary = boundary_geometry(&details.boundary);
      ensure_topology(&boundary)?;
      let id = Uuid::now_v7();
      let (amount, unit) = details.area.measurement();
      tx.execute(
        "INSERT INTO plots (id, farm_id, name, geometry, area, unit_of_area, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id.to_string(), farm.to_string(), details.name, encode_geometry(&boundary)?, amount, unit.as_str(), details.status.as_str()],
      )?;
      Ok(Plot { id, farm, details })
    })
  }

  /// Reads a live plot from the authorized farm.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails or the plot is outside the farm.
  pub fn get_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Plot, PlotError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists live plots by identifier using an optional status filter and exclusive cursor.
  ///
  /// # Errors
  ///
  /// Returns an error if the limit is invalid or authorization or storage fails.
  pub fn list_plots(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    status: Option<PlotStatus>,
    limit: u16,
    after: Option<Uuid>,
  ) -> Result<PlotPage, PlotError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      if !(1..=200).contains(&limit) {
        return Err(PlotError::InvalidPageSize);
      }
      let mut query = tx.prepare(
        "SELECT id, farm_id, name, geometry, area, unit_of_area, status FROM plots
         WHERE farm_id = ?1 AND deleted = 0 AND (?2 IS NULL OR status = ?2)
           AND (?3 IS NULL OR id > ?3) ORDER BY id LIMIT ?4",
      )?;
      let mut plots = query.query_map(
        params![farm.to_string(), status.map(PlotStatus::as_str), after.map(|id| id.to_string()), limit + 1],
        decode,
      )?.collect::<rusqlite::Result<Vec<_>>>()?;
      let next = if plots.len() > usize::from(limit) {
        plots.pop();
        plots.last().map(|plot| plot.id)
      } else {
        None
      };
      Ok((plots, next))
    })
  }

  /// Edits a plot if its boundary fits unfinished cycles and its snapshot still matches.
  ///
  /// # Errors
  ///
  /// Returns an error for an invalid boundary, a stale snapshot, a missing plot, or authorization or storage failure.
  pub fn edit_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    expected: &Plot,
    details: &PlotDetails,
  ) -> Result<(), PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let current = get(tx, farm, expected.id)?;
      let boundary = boundary_geometry(&details.boundary);
      check_boundary(tx, expected.id, &boundary)?;
      if current != *expected {
        return Err(PlotError::Conflict);
      }
      let (amount, unit) = details.area.measurement();
      tx.execute(
        "UPDATE plots SET name = ?2, geometry = ?3, area = ?4, unit_of_area = ?5, status = ?6 WHERE id = ?1",
        params![expected.id.to_string(), details.name, encode_geometry(&boundary)?, amount, unit.as_str(), details.status.as_str()],
      )?;
      Ok(())
    })
  }

  /// Replaces only the plot boundary after checking unfinished cycles.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent, the boundary is invalid, or authorization or storage fails.
  pub fn mark_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    polygons: &[Polygon],
  ) -> Result<(), PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      ensure_plot(tx, farm, id)?;
      let boundary = boundary_geometry(polygons);
      check_boundary(tx, id, &boundary)?;
      tx.execute(
        "UPDATE plots SET geometry = ?2 WHERE id = ?1",
        params![id.to_string(), encode_geometry(&boundary)?],
      )?;
      Ok(())
    })
  }

  /// Clears the boundary while preserving name, area, and planting status.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent or authorization or storage fails.
  pub fn demark_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let empty = encode_geometry(&boundary_geometry(&[]))?;
      require_update(tx.execute(
        "UPDATE plots SET geometry = ?3 WHERE farm_id = ?1 AND id = ?2 AND deleted = 0",
        params![farm.to_string(), id.to_string(), empty],
      )?)
    })
  }

  /// Changes only the recorded plot measurement.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent or authorization or storage fails.
  pub fn remeasure_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    area: Area,
  ) -> Result<(), PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let (amount, unit) = area.measurement();
      require_update(tx.execute(
        "UPDATE plots SET area = ?3, unit_of_area = ?4 WHERE farm_id = ?1 AND id = ?2 AND deleted = 0",
        params![farm.to_string(), id.to_string(), amount, unit.as_str()],
      )?)
    })
  }

  /// Allows a plot to start crop cycles.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent or authorization or storage fails.
  pub fn activate_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), PlotError> {
    self.set_plot_status(actor, farm, id, PlotStatus::Active)
  }

  /// Sets a plot to resting so new crop cycles cannot start.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent or authorization or storage fails.
  pub fn rest_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), PlotError> {
    self.set_plot_status(actor, farm, id, PlotStatus::Resting)
  }

  /// Updates the planting status of a live plot in the authorized farm.
  fn set_plot_status(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    status: PlotStatus,
  ) -> Result<(), PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      require_update(tx.execute(
        "UPDATE plots SET status = ?3 WHERE farm_id = ?1 AND id = ?2 AND deleted = 0",
        params![farm.to_string(), id.to_string(), status.as_str()],
      )?)
    })
  }

  /// Soft-deletes a plot that has no live cycles or active tasks.
  ///
  /// # Errors
  ///
  /// Returns an error if the plot is absent, has dependents, or authorization or storage fails.
  pub fn delete_plot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<(), PlotError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      ensure_plot(tx, farm, id)?;
      let affected = tx.execute(
        "UPDATE plots SET deleted = 1 WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM cycles WHERE plot_id = ?1 AND deleted = 0)
         AND NOT EXISTS (SELECT 1 FROM tasks WHERE plot_id = ?1 AND deleted = 0 AND status IN ('Planned', 'InProgress'))",
        [id.to_string()],
      )?;
      if affected == 0 {
        return Err(PlotError::HasDependents);
      }
      Ok(())
    })
  }
}

/// Returns an error when a scoped update cannot find a live plot.
fn require_update(affected: usize) -> Result<(), PlotError> {
  if affected == 0 {
    Err(PlotError::NotFound)
  } else {
    Ok(())
  }
}

/// Checks plot ownership without decoding its editable fields.
fn ensure_plot(tx: &Connection, farm: Uuid, id: Uuid) -> Result<(), PlotError> {
  if !tx
    .prepare(
      "SELECT 1 FROM plots WHERE farm_id = ?1 AND id = ?2 AND deleted = 0",
    )?
    .exists(params![farm.to_string(), id.to_string()])?
  {
    return Err(PlotError::NotFound);
  }
  Ok(())
}

/// Reads and decodes a live plot from the specified farm.
pub(crate) fn get(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Plot, PlotError> {
  tx.query_row(
    "SELECT id, farm_id, name, geometry, area, unit_of_area, status FROM plots WHERE farm_id = ?1 AND id = ?2 AND deleted = 0",
    params![farm.to_string(), id.to_string()], decode,
  ).optional()?.ok_or(PlotError::NotFound)
}

/// Validates stored plot identifiers, geometry, area, and status.
fn decode(row: &Row<'_>) -> rusqlite::Result<Plot> {
  let id = read_uuid_v7(row, 0)?;
  let farm = read_uuid_v7(row, 1)?;
  let name = row.get::<_, String>(2)?;
  let Geometry::MultiPolygon {
    coordinates: boundary,
  } = decode_geometry(row, 3)?
  else {
    return Err(invalid_column(
      3,
      Type::Text,
      "plot boundary must be a multipolygon",
    ));
  };
  let unit = UnitOfArea::parse(&row.get::<_, String>(5)?)
    .ok_or_else(|| invalid_column(5, Type::Text, "invalid area unit"))?;
  let area = Area::new(row.get(4)?, unit)
    .ok_or_else(|| invalid_column(4, Type::Real, "invalid area"))?;
  let status = match row.get::<_, String>(6)?.as_str() {
    "Active" => PlotStatus::Active,
    "Resting" => PlotStatus::Resting,
    _ => return Err(invalid_column(6, Type::Text, "invalid plot status")),
  };
  let details = PlotDetails::new(&name, boundary, area, status)
    .ok_or_else(|| invalid_column(2, Type::Text, "invalid plot name"))?;
  Ok(Plot { id, farm, details })
}

/// Constructs the multipolygon stored for a plot boundary.
fn boundary_geometry(polygons: &[Polygon]) -> Geometry {
  Geometry::MultiPolygon {
    coordinates: polygons.to_vec(),
  }
}

/// Checks a proposed plot boundary against every live unfinished cycle.
fn check_boundary(
  tx: &Connection,
  id: Uuid,
  boundary: &Geometry,
) -> Result<(), PlotError> {
  ensure_topology(boundary)?;
  let mut query = tx.prepare("SELECT occupied_land FROM cycles WHERE plot_id = ?1 AND deleted = 0 AND ended_at IS NULL")?;
  let mut rows = query.query([id.to_string()])?;
  while let Some(row) = rows.next()? {
    let land = decode_geometry(row, 0)?;
    let Geometry::Polygon { coordinates } = &land else {
      return Err(
        invalid_column(0, Type::Text, "occupied land must be a polygon").into(),
      );
    };
    ensure_topology(&land)?;
    if let Geometry::MultiPolygon {
      coordinates: polygons,
    } = boundary
      && polygons.iter().any(|polygon| !polygon.rings().is_empty())
      && !coordinates.rings().is_empty()
      && !boundary.contains(&land)
    {
      return Err(PlotError::LandOutsideBoundary);
    }
  }
  Ok(())
}

/// Rejects structurally valid geometry with invalid planar topology.
fn ensure_topology(geometry: &Geometry) -> Result<(), PlotError> {
  if geometry.is_valid() {
    Ok(())
  } else {
    Err(PlotError::InvalidTopology)
  }
}
