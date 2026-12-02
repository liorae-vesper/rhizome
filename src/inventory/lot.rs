//! Atomic harvest lot allocation and origin snapshots.

use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::Permission,
  cycle::{self, CycleError},
  harvest::{self, HarvestError},
  storage::{invalid_column, read_uuid_v7},
};

use super::{
  InventoryError, MovementKind, Stock, StockKind, deposit, get, positive,
  require_positive, required_text,
};

/// A request to allocate part of a harvest to a new lot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LotAllocation {
  /// The name of the new lot.
  pub name: String,
  /// The initial storage location.
  pub location: String,
  /// The positive amount to allocate in the harvest's unit.
  pub quantity: BigDecimal,
  /// The allocation time.
  pub at: DateTime<Utc>,
}

/// A harvest lot with its fixed production origin and current stock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarvestLot {
  /// The harvest from which the lot was allocated.
  pub harvest: Uuid,
  /// The original cycle that produced the harvest.
  pub cycle: Uuid,
  /// The original plot.
  pub plot: Uuid,
  /// The species recorded at allocation.
  pub species: Uuid,
  /// The quantity originally allocated.
  pub allocated: BigDecimal,
  /// The lot's stock identifier and current balances.
  pub stock: Stock,
}

impl Database {
  /// Allocates part of a harvest and records its production origin and initial balance.
  ///
  /// # Errors
  ///
  /// Returns an error if the harvest is missing, the allocation is invalid, or authorization or storage fails.
  pub fn create_lot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    harvest_id: Uuid,
    input: &LotAllocation,
  ) -> Result<Uuid, InventoryError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let name = required_text(&input.name)?;
      let location = required_text(&input.location)?;
      require_positive(&input.quantity)?;
      let harvest = harvest::get(tx, farm, harvest_id).map_err(harvest_error)?;
      let cycle = cycle::get(tx, farm, harvest.cycle).map_err(cycle_error)?;
      let mut query = tx.prepare("SELECT capacity FROM stock_items WHERE harvest_id = ?1 AND kind = 'Harvest'")?;
      let mut rows = query.query([harvest_id.to_string()])?;
      let mut used = input.quantity.clone();
      while let Some(row) = rows.next()? { used += positive(row, 0)?; }
      if &used > harvest.details.yield_amount.amount() { return Err(InventoryError::OverAllocation); }
      let id = Uuid::now_v7();
      tx.execute(
        "INSERT INTO stock_items (id, farm_id, name, unit, kind, harvest_id, capacity) VALUES (?1, ?2, ?3, ?4, 'Harvest', ?5, ?6)",
        params![id.to_string(), farm.to_string(), name, harvest.details.yield_amount.unit().label(), harvest_id.to_string(), input.quantity.to_string()],
      )?;
      tx.execute(
        "INSERT INTO harvest_lot_origins (stock_id, cycle_id, plot_id, species_id) VALUES (?1, ?2, ?3, ?4)",
        params![id.to_string(), cycle.id.to_string(), cycle.plot.to_string(), cycle.details.species.to_string()],
      )?;
      deposit(tx, id, location, &input.quantity, input.at, MovementKind::Harvest)?;
      Ok(id)
    })
  }

  /// Reads a farm harvest lot and returns no lot for an input batch.
  ///
  /// # Errors
  ///
  /// Returns an error if stock is outside the farm or authorization or storage fails.
  pub fn get_lot(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Option<HarvestLot>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      lot(tx, get(tx, farm, id)?)
    })
  }

  /// Lists the lots allocated from a farm harvest in stock identifier order.
  ///
  /// # Errors
  ///
  /// Returns an error if the harvest is missing or authorization or storage fails.
  pub fn list_lots(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<HarvestLot>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      harvest::get(tx, farm, id).map_err(harvest_error)?;
      list(tx, farm, id, "SELECT id FROM stock_items WHERE harvest_id = ?1 AND kind = 'Harvest' ORDER BY id")
    })
  }

  /// Lists the lots originating from a farm cycle in stock identifier order.
  ///
  /// # Errors
  ///
  /// Returns an error if the cycle is missing or authorization or storage fails.
  pub fn lots_by_cycle(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<HarvestLot>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      cycle::get(tx, farm, id).map_err(cycle_error)?;
      for_cycle(tx, farm, id)
    })
  }
}

/// Reads the immutable harvest origin for a scoped stock batch.
pub(crate) fn lot(
  tx: &Connection,
  stock: Stock,
) -> Result<Option<HarvestLot>, InventoryError> {
  let StockKind::Harvest { harvest, capacity } = &stock.kind else {
    return Ok(None);
  };
  let (cycle, plot, species) = tx.query_row(
    "SELECT o.cycle_id, o.plot_id, o.species_id
     FROM harvest_lot_origins o JOIN plots p ON p.id = o.plot_id JOIN harvests h ON h.id = ?1 AND h.cycle_id = o.cycle_id
     WHERE o.stock_id = ?2 AND p.farm_id = ?3 AND h.unit_of_yield = ?4",
    params![harvest.to_string(), stock.id.to_string(), stock.farm.to_string(), stock.unit],
    |row| Ok((read_uuid_v7(row, 0)?, read_uuid_v7(row, 1)?, read_uuid_v7(row, 2)?)),
  ).optional()?.ok_or_else(|| invalid_column(0, Type::Text, "invalid harvest lot origin"))?;
  Ok(Some(HarvestLot {
    harvest: *harvest,
    cycle,
    plot,
    species,
    allocated: capacity.clone(),
    stock,
  }))
}

/// Loads scoped lot snapshots for the identifiers returned by a fixed query.
fn list(
  tx: &Connection,
  farm: Uuid,
  source: Uuid,
  sql: &str,
) -> Result<Vec<HarvestLot>, InventoryError> {
  let mut query = tx.prepare(sql)?;
  let rows =
    query.query_map([source.to_string()], |row| read_uuid_v7(row, 0))?;
  rows
    .map(|id| {
      lot(tx, get(tx, farm, id?)?)?.ok_or_else(|| {
        invalid_column(0, Type::Text, "lot origin references input stock")
          .into()
      })
    })
    .collect()
}

/// Preserves storage failures and translates a missing harvest into an inventory error.
fn harvest_error(error: HarvestError) -> InventoryError {
  match error {
    HarvestError::Storage(error) => InventoryError::Storage(error),
    _ => InventoryError::NotFound,
  }
}

/// Preserves storage failures and translates a missing crop cycle into an inventory error.
fn cycle_error(error: CycleError) -> InventoryError {
  match error {
    CycleError::Storage(error) => InventoryError::Storage(error),
    _ => InventoryError::NotFound,
  }
}

/// Loads lot snapshots originating from a cycle.
pub(crate) fn for_cycle(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Vec<HarvestLot>, InventoryError> {
  list(
    tx,
    farm,
    id,
    "SELECT stock_id FROM harvest_lot_origins WHERE cycle_id = ?1 ORDER BY stock_id",
  )
}
