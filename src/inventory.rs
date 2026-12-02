//! Exact stock balances, movement history, and harvest lot allocation.

mod lot;

pub use lot::{HarvestLot, LotAllocation};
pub(crate) use lot::{for_cycle as lots_for_cycle, lot as read_lot};

use bigdecimal::{BigDecimal, Zero};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use uuid::Uuid;

use crate::{
  Database,
  access::{AccessError, Permission},
  names::trim_name,
  storage::{
    invalid_column, read_decimal, read_optional_uuid, read_timestamp,
    read_uuid_v7, timestamp_text,
  },
};

/// Optional supplier details recorded for an input batch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceiptOrigin {
  /// The recorded supplier.
  pub supplier: Option<String>,
  /// The supplier's batch reference.
  pub supplier_batch: Option<String>,
}

impl ReceiptOrigin {
  /// Validates and trims each supplied origin field.
  fn normalized(self) -> Result<Self, InventoryError> {
    Ok(Self {
      supplier: self
        .supplier
        .as_deref()
        .map(required_text)
        .transpose()?
        .map(str::to_owned),
      supplier_batch: self
        .supplier_batch
        .as_deref()
        .map(required_text)
        .transpose()?
        .map(str::to_owned),
    })
  }
}

/// A receipt of a new input batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
  /// The description of the input.
  pub name: String,
  /// The inventory unit, retained as supplied after trimming.
  pub unit: String,
  /// The initial storage location.
  pub location: String,
  /// The positive quantity received.
  pub quantity: BigDecimal,
  /// The time of receipt.
  pub at: DateTime<Utc>,
  /// Optional supplier details.
  pub origin: ReceiptOrigin,
}

/// A requested change to one stock batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StockChange {
  /// Consumes a positive quantity from one location.
  Use {
    /// The source location.
    location: String,
    /// The amount consumed.
    quantity: BigDecimal,
  },
  /// Moves a positive quantity between two distinct locations.
  Transfer {
    /// The source location.
    from: String,
    /// The destination location.
    to: String,
    /// The amount transferred.
    quantity: BigDecimal,
  },
  /// Replaces one location's balance with a nonnegative count.
  Adjust {
    /// The counted location.
    location: String,
    /// The physically observed quantity.
    quantity: BigDecimal,
  },
}

/// The production source and capacity of a stock batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StockKind {
  /// Inputs received from outside the farm.
  Input,
  /// Produce allocated from a recorded harvest.
  Harvest {
    /// The source harvest.
    harvest: Uuid,
    /// The original allocated quantity.
    capacity: BigDecimal,
  },
}

/// The recorded quantity at a location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Balance {
  /// The storage location.
  pub location: String,
  /// The remaining quantity in the stock unit.
  pub quantity: BigDecimal,
}

/// A farm stock batch and its current balances.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stock {
  /// The batch identifier.
  pub id: Uuid,
  /// The farm that owns the batch.
  pub farm: Uuid,
  /// The batch name.
  pub name: String,
  /// The unit used for all balances and movements.
  pub unit: String,
  /// Where the batch came from and any associated capacity.
  pub kind: StockKind,
  /// Current location balances in location order.
  pub balances: Vec<Balance>,
  /// Optional supplier details for an input batch.
  pub origin: ReceiptOrigin,
}

/// The operation represented by a stock movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovementKind {
  /// Received an external input batch.
  Receipt,
  /// Consumed stock from a location.
  Use,
  /// Moved stock between locations.
  Transfer,
  /// Recorded a physical count.
  Adjustment,
  /// Consumed stock through a journal activity.
  JournalUse,
  /// Reversed a journal consumption.
  JournalReversal,
  /// Allocated part of a harvest.
  Harvest,
}

impl MovementKind {
  /// Returns the label written to the movement ledger.
  fn label(self) -> &'static str {
    match self {
      Self::Receipt => "Receipt",
      Self::Use => "Use",
      Self::Transfer => "Transfer",
      Self::Adjustment => "Adjustment",
      Self::JournalUse => "JournalUse",
      Self::JournalReversal => "JournalReversal",
      Self::Harvest => "Harvest",
    }
  }

  /// Decodes a stored movement label.
  fn parse(value: &str) -> Option<Self> {
    [
      Self::Receipt,
      Self::Use,
      Self::Transfer,
      Self::Adjustment,
      Self::JournalUse,
      Self::JournalReversal,
      Self::Harvest,
    ]
    .into_iter()
    .find(|kind| kind.label() == value)
  }
}

/// A chronological stock movement ledger entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Movement {
  /// The ledger sequence number.
  pub sequence: i64,
  /// The operation that moved stock.
  pub kind: MovementKind,
  /// The source location if applicable.
  pub from: Option<String>,
  /// The destination location if applicable.
  pub to: Option<String>,
  /// The quantity moved or the signed difference for an adjustment.
  pub quantity: BigDecimal,
  /// The time the movement took place.
  pub at: DateTime<Utc>,
  /// The originating journal activity if applicable.
  pub activity: Option<Uuid>,
}

/// An inventory or harvest allocation failure.
#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
  /// A required stock or production record is missing or outside the farm.
  #[error("stock or production record not found")]
  NotFound,
  /// A required stock description or location is blank.
  #[error("stock text cannot be blank")]
  BlankText,
  /// A quantity violates the operation's sign requirement.
  #[error("invalid stock quantity")]
  InvalidQuantity,
  /// A transfer names the same location twice.
  #[error("stock transfer locations must differ")]
  SameLocation,
  /// The source location has insufficient stock.
  #[error("insufficient stock at the source location")]
  InsufficientStock,
  /// A physical count would exceed the harvest lot allocation.
  #[error("harvest lot balance exceeds its allocation")]
  OverCapacity,
  /// A requested allocation exceeds the harvest's remaining yield.
  #[error("lot allocation exceeds harvest yield")]
  OverAllocation,
  /// No supplier detail was supplied.
  #[error("at least one stock origin detail is required")]
  EmptyOrigin,
  /// Origin details can only be recorded for input stock.
  #[error("origin details are only available for input stock")]
  NotInput,
  /// An origin detail has already been recorded with a different value.
  #[error("recorded stock origin cannot be changed")]
  OriginConflict,
  /// Farm authorization failed.
  #[error(transparent)]
  Access(#[from] AccessError),
  /// SQLite failed or returned invalid data.
  #[error(transparent)]
  Storage(#[from] rusqlite::Error),
}

impl Database {
  /// Creates an input batch with its initial balance, origin, and movement.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid receipt values or failed authorization or storage.
  pub fn receive_stock(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    input: Receipt,
  ) -> Result<Uuid, InventoryError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let name = required_text(&input.name)?;
      let unit = required_text(&input.unit)?;
      let location = required_text(&input.location)?;
      require_positive(&input.quantity)?;
      let origin = input.origin.normalized()?;
      let id = Uuid::now_v7();
      tx.execute("INSERT INTO stock_items (id, farm_id, name, unit, kind) VALUES (?1, ?2, ?3, ?4, 'Input')",
        params![id.to_string(), farm.to_string(), name, unit])?;
      write_origin(tx, id, &origin)?;
      deposit(tx, id, location, &input.quantity, input.at, MovementKind::Receipt)?;
      Ok(id)
    })
  }

  /// Consumes, transfers, or counts stock and records the movement atomically.
  ///
  /// # Errors
  ///
  /// Returns an error for invalid changes, missing stock, insufficient balance, or failed authorization or storage.
  pub fn change_stock(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    at: DateTime<Utc>,
    change: &StockChange,
  ) -> Result<(), InventoryError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      apply_change(tx, &get(tx, farm, id)?, at, change)
    })
  }

  /// Fills missing supplier details without replacing any recorded value.
  ///
  /// # Errors
  ///
  /// Returns an error for incompatible origin details or failed authorization or storage.
  pub fn record_stock_origin(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
    origin: ReceiptOrigin,
  ) -> Result<(), InventoryError> {
    self.authorized(actor, farm, Permission::Write, |tx| {
      let stock = get(tx, farm, id)?;
      if stock.kind != StockKind::Input {
        return Err(InventoryError::NotInput);
      }
      let origin = origin.normalized()?;
      if origin == ReceiptOrigin::default() {
        return Err(InventoryError::EmptyOrigin);
      }
      if conflicts(stock.origin.supplier.as_deref(), origin.supplier.as_deref())
        || conflicts(
          stock.origin.supplier_batch.as_deref(),
          origin.supplier_batch.as_deref(),
        )
      {
        return Err(InventoryError::OriginConflict);
      }
      write_origin(tx, id, &origin)?;
      Ok(())
    })
  }

  /// Reads a batch with its balances and provenance in the authorized farm.
  ///
  /// # Errors
  ///
  /// Returns an error if stock is absent or authorization or storage fails.
  pub fn get_stock(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Stock, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| get(tx, farm, id))
  }

  /// Lists batch snapshots in stock identifier order.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn list_stock(
    &mut self,
    actor: Uuid,
    farm: Uuid,
  ) -> Result<Vec<Stock>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      let mut query = tx
        .prepare("SELECT id FROM stock_items WHERE farm_id = ?1 ORDER BY id")?;
      let ids =
        query.query_map([farm.to_string()], |row| read_uuid_v7(row, 0))?;
      ids.map(|id| get(tx, farm, id?)).collect()
    })
  }

  /// Lists the distinct stock units recorded for the farm.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn inventory_units(
    &mut self,
    actor: Uuid,
    farm: Uuid,
  ) -> Result<Vec<String>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| labels(tx, farm,
      "SELECT DISTINCT unit FROM stock_items WHERE farm_id = ?1 ORDER BY unit"))
  }

  /// Lists the distinct recorded stock locations, including those with a zero balance.
  ///
  /// # Errors
  ///
  /// Returns an error if authorization or storage fails.
  pub fn inventory_locations(
    &mut self,
    actor: Uuid,
    farm: Uuid,
  ) -> Result<Vec<String>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| labels(tx, farm,
      "SELECT DISTINCT b.location FROM stock_balances b JOIN stock_items s ON s.id = b.stock_id WHERE s.farm_id = ?1 ORDER BY b.location"))
  }

  /// Reads a farm batch's history in ledger order.
  ///
  /// # Errors
  ///
  /// Returns an error if stock is absent or authorization or storage fails.
  pub fn stock_history(
    &mut self,
    actor: Uuid,
    farm: Uuid,
    id: Uuid,
  ) -> Result<Vec<Movement>, InventoryError> {
    self.authorized(actor, farm, Permission::Read, |tx| {
      get(tx, farm, id)?;
      let mut query = tx.prepare("SELECT sequence, kind, from_location, to_location, quantity, occurred_at, activity_id FROM stock_movements WHERE stock_id = ?1 ORDER BY sequence")?;
      Ok(query.query_map([id.to_string()], decode_movement)?.collect::<rusqlite::Result<_>>()?)
    })
  }
}

/// Reads a scoped batch and then loads its exact location balances.
pub(crate) fn get(
  tx: &Connection,
  farm: Uuid,
  id: Uuid,
) -> Result<Stock, InventoryError> {
  let mut stock = tx.query_row(
    "SELECT s.id, s.farm_id, s.name, s.unit, s.kind, s.harvest_id, s.capacity, o.supplier, o.supplier_batch
     FROM stock_items s LEFT JOIN stock_receipt_origins o ON o.stock_id = s.id WHERE s.farm_id = ?1 AND s.id = ?2",
    params![farm.to_string(), id.to_string()], decode_stock,
  ).optional()?.ok_or(InventoryError::NotFound)?;
  let mut query = tx.prepare("SELECT location, quantity FROM stock_balances WHERE stock_id = ?1 ORDER BY location")?;
  stock.balances = query
    .query_map([id.to_string()], |row| {
      Ok(Balance {
        location: row.get(0)?,
        quantity: nonnegative(row, 1)?,
      })
    })?
    .collect::<rusqlite::Result<_>>()?;
  Ok(stock)
}

/// Decodes stock provenance and optional supplier metadata.
fn decode_stock(row: &Row<'_>) -> rusqlite::Result<Stock> {
  let harvest = read_optional_uuid(row, 5)?;
  let kind = match (row.get::<_, String>(4)?.as_str(), harvest) {
    ("Input", None) if row.get::<_, Option<String>>(6)?.is_none() => {
      StockKind::Input
    }
    ("Harvest", Some(harvest)) => StockKind::Harvest {
      harvest,
      capacity: positive(row, 6)?,
    },
    _ => return Err(invalid_column(4, Type::Text, "invalid stock provenance")),
  };
  Ok(Stock {
    id: read_uuid_v7(row, 0)?,
    farm: read_uuid_v7(row, 1)?,
    name: row.get(2)?,
    unit: row.get(3)?,
    kind,
    balances: Vec::new(),
    origin: ReceiptOrigin {
      supplier: row.get(7)?,
      supplier_batch: row.get(8)?,
    },
  })
}

/// Decodes a single ledger entry.
fn decode_movement(row: &Row<'_>) -> rusqlite::Result<Movement> {
  Ok(Movement {
    sequence: row.get(0)?,
    kind: MovementKind::parse(&row.get::<_, String>(1)?)
      .ok_or_else(|| invalid_column(1, Type::Text, "invalid movement kind"))?,
    from: row.get(2)?,
    to: row.get(3)?,
    quantity: read_decimal(row, 4)?,
    at: read_timestamp(row, 5)?.ok_or_else(|| {
      invalid_column(5, Type::Text, "missing movement timestamp")
    })?,
    activity: read_optional_uuid(row, 6)?,
  })
}

/// Reads distinct stock labels selected by a fixed query.
fn labels(
  tx: &Connection,
  farm: Uuid,
  sql: &str,
) -> Result<Vec<String>, InventoryError> {
  Ok(
    tx.prepare(sql)?
      .query_map([farm.to_string()], |row| row.get(0))?
      .collect::<rusqlite::Result<_>>()?,
  )
}

/// Applies the balance changes and writes one movement while holding a write transaction.
fn apply_change(
  tx: &Connection,
  stock: &Stock,
  at: DateTime<Utc>,
  change: &StockChange,
) -> Result<(), InventoryError> {
  let id = stock.id;
  let (kind, from, to, quantity) = match change {
    StockChange::Use { location, quantity } => {
      let location = required_text(location)?;
      require_positive(quantity)?;
      change_balance(tx, id, location, &-quantity)?;
      (MovementKind::Use, Some(location), None, quantity.clone())
    }
    StockChange::Transfer { from, to, quantity } => {
      let from = required_text(from)?;
      let to = required_text(to)?;
      if from == to {
        return Err(InventoryError::SameLocation);
      }
      require_positive(quantity)?;
      change_balance(tx, id, from, &-quantity)?;
      change_balance(tx, id, to, quantity)?;
      (
        MovementKind::Transfer,
        Some(from),
        Some(to),
        quantity.clone(),
      )
    }
    StockChange::Adjust { location, quantity } => {
      let location = required_text(location)?;
      if quantity < &BigDecimal::zero() {
        return Err(InventoryError::InvalidQuantity);
      }
      let current = balance(tx, id, location)?;
      let delta = quantity - current;
      if delta.is_zero() {
        return Ok(());
      }
      if let StockKind::Harvest { capacity, .. } = &stock.kind {
        let total: BigDecimal =
          stock.balances.iter().map(|entry| &entry.quantity).sum();
        if total + &delta > *capacity {
          return Err(InventoryError::OverCapacity);
        }
      }
      write_balance(tx, id, location, quantity)?;
      (
        MovementKind::Adjustment,
        Some(location),
        Some(location),
        delta,
      )
    }
  };
  record_movement(
    tx,
    id,
    LedgerEntry {
      kind,
      from,
      to,
      quantity: &quantity,
      at,
      activity: None,
    },
  )?;
  Ok(())
}

/// Reads a location balance, using zero for a location with no record.
fn balance(
  tx: &Connection,
  id: Uuid,
  location: &str,
) -> rusqlite::Result<BigDecimal> {
  Ok(tx.query_row("SELECT quantity FROM stock_balances WHERE stock_id = ?1 AND location = ?2",
    params![id.to_string(), location], |row| nonnegative(row, 0)).optional()?.unwrap_or_default())
}

/// Applies an exact signed change and rejects a negative result.
pub(crate) fn change_balance(
  tx: &Connection,
  id: Uuid,
  location: &str,
  delta: &BigDecimal,
) -> Result<(), InventoryError> {
  let next = balance(tx, id, location)? + delta;
  if next < BigDecimal::zero() {
    return Err(InventoryError::InsufficientStock);
  }
  write_balance(tx, id, location, &next)?;
  Ok(())
}

/// Replaces the quantity at one storage location.
fn write_balance(
  tx: &Connection,
  id: Uuid,
  location: &str,
  quantity: &BigDecimal,
) -> rusqlite::Result<()> {
  tx.execute("INSERT INTO stock_balances (stock_id, location, quantity) VALUES (?1, ?2, ?3)
    ON CONFLICT(stock_id, location) DO UPDATE SET quantity = excluded.quantity",
    params![id.to_string(), location, quantity.to_string()])?;
  Ok(())
}

/// Records an initial balance and its source movement.
fn deposit(
  tx: &Connection,
  id: Uuid,
  location: &str,
  quantity: &BigDecimal,
  at: DateTime<Utc>,
  kind: MovementKind,
) -> Result<(), InventoryError> {
  write_balance(tx, id, location, quantity)?;
  record_movement(
    tx,
    id,
    LedgerEntry {
      kind,
      from: None,
      to: Some(location),
      quantity,
      at,
      activity: None,
    },
  )?;
  Ok(())
}

/// Values written together as a single ledger entry.
#[derive(Clone, Copy)]
pub(crate) struct LedgerEntry<'a> {
  /// The recorded operation.
  pub kind: MovementKind,
  /// The location debited, when applicable.
  pub from: Option<&'a str>,
  /// The location credited, when applicable.
  pub to: Option<&'a str>,
  /// The exact quantity written to the ledger.
  pub quantity: &'a BigDecimal,
  /// The occurrence time.
  pub at: DateTime<Utc>,
  /// The journal activity that caused the movement, when applicable.
  pub activity: Option<Uuid>,
}

/// Appends a movement in the caller's stock transaction.
pub(crate) fn record_movement(
  tx: &Connection,
  stock: Uuid,
  entry: LedgerEntry<'_>,
) -> rusqlite::Result<()> {
  tx.execute(
    "INSERT INTO stock_movements (stock_id, kind, from_location, to_location, quantity, occurred_at, activity_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    params![stock.to_string(), entry.kind.label(), entry.from, entry.to, entry.quantity.to_string(), timestamp_text(entry.at), entry.activity.map(|id| id.to_string())],
  )?;
  Ok(())
}

/// Writes only missing supplier details.
fn write_origin(
  tx: &Connection,
  id: Uuid,
  origin: &ReceiptOrigin,
) -> rusqlite::Result<()> {
  tx.execute(
    "INSERT INTO stock_receipt_origins (stock_id, supplier, supplier_batch) VALUES (?1, ?2, ?3)
     ON CONFLICT(stock_id) DO UPDATE SET supplier = COALESCE(stock_receipt_origins.supplier, excluded.supplier),
       supplier_batch = COALESCE(stock_receipt_origins.supplier_batch, excluded.supplier_batch)",
    params![id.to_string(), origin.supplier, origin.supplier_batch],
  )?;
  Ok(())
}

/// Detects unequal values when both origin fields are populated.
fn conflicts(old: Option<&str>, new: Option<&str>) -> bool {
  old.zip(new).is_some_and(|(old, new)| old != new)
}

/// Trims a required stock field and rejects an empty value.
fn required_text(value: &str) -> Result<&str, InventoryError> {
  let value = trim_name(value);
  if value.is_empty() {
    Err(InventoryError::BlankText)
  } else {
    Ok(value)
  }
}

/// Requires a stock quantity to be strictly positive.
fn require_positive(value: &BigDecimal) -> Result<(), InventoryError> {
  if value <= &BigDecimal::zero() {
    Err(InventoryError::InvalidQuantity)
  } else {
    Ok(())
  }
}

/// Rejects an invalid negative stored balance.
fn nonnegative(row: &Row<'_>, index: usize) -> rusqlite::Result<BigDecimal> {
  let value = read_decimal(row, index)?;
  if value < BigDecimal::zero() {
    Err(invalid_column(index, Type::Text, "negative stock balance"))
  } else {
    Ok(value)
  }
}

/// Reads a strictly positive stored allocation.
fn positive(row: &Row<'_>, index: usize) -> rusqlite::Result<BigDecimal> {
  let value = read_decimal(row, index)?;
  if value <= BigDecimal::zero() {
    Err(invalid_column(index, Type::Text, "invalid lot allocation"))
  } else {
    Ok(value)
  }
}
