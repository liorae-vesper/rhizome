//! Inventory balances, provenance, and immutable harvest allocations.

use bigdecimal::BigDecimal;
use rhizome::{
  Database,
  harvest::{HarvestDetails, UnitOfYield, Yield},
  inventory::{
    InventoryError, LotAllocation, MovementKind, Receipt, ReceiptOrigin,
    StockChange,
  },
};

#[path = "support/planted_farm.rs"]
mod fixture;
use fixture::{planted_farm, setup};

#[test]
fn inventory_moves_exact_balances_and_rolls_back_failed_transfers() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, other) = setup(&dir.path().join("stock.sqlite"));
  let at = "2026-01-01T00:00:00Z".parse().unwrap();
  let stock = db.receive_stock(actor, farm, seed_receipt()).unwrap();
  assert!(matches!(
    db.get_stock(actor, other, stock),
    Err(InventoryError::NotFound)
  ));
  assert!(matches!(
    db.change_stock(
      actor,
      farm,
      stock,
      at,
      &StockChange::Transfer {
        from: "barn".into(),
        to: "field".into(),
        quantity: BigDecimal::from(1),
      }
    ),
    Err(InventoryError::InsufficientStock)
  ));
  db.change_stock(
    actor,
    farm,
    stock,
    at,
    &StockChange::Transfer {
      from: "barn".into(),
      to: "field".into(),
      quantity: "0.1".parse().unwrap(),
    },
  )
  .unwrap();
  db.change_stock(
    actor,
    farm,
    stock,
    at,
    &StockChange::Use {
      location: "field".into(),
      quantity: "0.1".parse().unwrap(),
    },
  )
  .unwrap();
  db.change_stock(
    actor,
    farm,
    stock,
    at,
    &StockChange::Adjust {
      location: "barn".into(),
      quantity: "0.2".parse().unwrap(),
    },
  )
  .unwrap();
  let view = db.get_stock(actor, farm, stock).unwrap();
  assert_eq!(view.name, "Seed");
  assert_eq!(
    view.balances[0].quantity,
    "0.2".parse::<BigDecimal>().unwrap()
  );
  assert_eq!(view.balances[1].quantity, BigDecimal::from(0));
  assert_eq!(
    db.inventory_locations(actor, farm).unwrap(),
    ["barn", "field"]
  );
  assert_eq!(db.inventory_units(actor, farm).unwrap(), ["kg"]);
  let kinds: Vec<_> = db
    .stock_history(actor, farm, stock)
    .unwrap()
    .into_iter()
    .map(|row| row.kind)
    .collect();
  assert_eq!(
    kinds,
    [
      MovementKind::Receipt,
      MovementKind::Transfer,
      MovementKind::Use
    ]
  );
}

#[test]
fn fills_missing_supplier_details_without_replacing_existing_values() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, _) = setup(&dir.path().join("stock.sqlite"));
  let stock = db.receive_stock(actor, farm, seed_receipt()).unwrap();
  db.record_stock_origin(
    actor,
    farm,
    stock,
    ReceiptOrigin {
      supplier: Some("Co-op".into()),
      supplier_batch: None,
    },
  )
  .unwrap();
  assert!(matches!(
    db.record_stock_origin(
      actor,
      farm,
      stock,
      ReceiptOrigin {
        supplier: Some("Another".into()),
        supplier_batch: None
      }
    ),
    Err(InventoryError::OriginConflict)
  ));
}

#[test]
fn lot_allocation_preserves_production_origin_and_caps_stock() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("lots.sqlite");
  let (mut db, actor, farm, cycle) = planted_farm(&path);
  let at = "2026-01-01T00:00:00Z".parse().unwrap();
  let crop = db.get_cycle(actor, farm, cycle).unwrap();
  let (plot, species) = (crop.plot, crop.details.species);
  let harvest = db
    .register_harvest(
      actor,
      farm,
      cycle,
      HarvestDetails {
        yield_amount: Yield::new(
          "0.3".parse().unwrap(),
          UnitOfYield::Kilograms,
        )
        .unwrap(),
        harvested_at: at,
      },
    )
    .unwrap()
    .id;
  let allocation = LotAllocation {
    name: "A".into(),
    location: "barn".into(),
    quantity: "0.2".parse().unwrap(),
    at,
  };
  let lot = db.create_lot(actor, farm, harvest, &allocation).unwrap();
  assert!(matches!(
    db.create_lot(actor, farm, harvest, &allocation),
    Err(InventoryError::OverAllocation)
  ));
  assert!(matches!(
    db.change_stock(
      actor,
      farm,
      lot,
      at,
      &StockChange::Adjust {
        location: "field".into(),
        quantity: "0.1".parse().unwrap(),
      }
    ),
    Err(InventoryError::OverCapacity)
  ));
  let view = db.get_lot(actor, farm, lot).unwrap().unwrap();
  assert_eq!(
    (view.harvest, view.cycle, view.plot, view.species),
    (harvest, cycle, plot, species)
  );
  assert_eq!(view.stock.unit, "Kilograms");
  assert_eq!(
    db.list_lots(actor, farm, harvest).unwrap(),
    std::slice::from_ref(&view)
  );
  assert_eq!(db.lots_by_cycle(actor, farm, cycle).unwrap(), [view]);
  let last = LotAllocation {
    quantity: "0.1".parse().unwrap(),
    ..allocation
  };
  let outcomes = race(&path, actor, |conn| {
    conn.create_lot(actor, farm, harvest, &last)
  });
  assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
  assert_eq!(
    outcomes
      .iter()
      .filter(|outcome| matches!(outcome, Err(InventoryError::OverAllocation)))
      .count(),
    1
  );
  assert_eq!(db.list_lots(actor, farm, harvest).unwrap().len(), 2);
}

#[allow(clippy::unwrap_used)]
fn seed_receipt() -> Receipt {
  Receipt {
    name: " Seed ".into(),
    unit: "kg".into(),
    location: "barn".into(),
    quantity: "0.30".parse().unwrap(),
    at: "2026-01-01T00:00:00Z".parse().unwrap(),
    origin: ReceiptOrigin::default(),
  }
}

#[test]
fn concurrent_uses_cannot_overdraw_a_batch() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("stock.sqlite");
  let (mut db, actor, farm, _) = setup(&path);
  let receipt = seed_receipt();
  let at = receipt.at;
  let stock = db.receive_stock(actor, farm, receipt).unwrap();
  let quantity: BigDecimal = "0.2".parse().unwrap();
  let change = StockChange::Use {
    location: "barn".into(),
    quantity,
  };
  let outcomes = race(&path, actor, |conn| {
    conn.change_stock(actor, farm, stock, at, &change)
  });
  assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
  assert_eq!(
    outcomes
      .iter()
      .filter(|outcome| matches!(
        outcome,
        Err(InventoryError::InsufficientStock)
      ))
      .count(),
    1
  );
  let balance = &db.get_stock(actor, farm, stock).unwrap().balances[0].quantity;
  assert_eq!(balance, &"0.1".parse::<BigDecimal>().unwrap());
}

#[allow(clippy::unwrap_used)]
fn race<T: Send>(
  path: &std::path::Path,
  actor: uuid::Uuid,
  operation: impl Fn(&mut Database) -> T + Sync,
) -> [T; 2] {
  let gate = std::sync::Barrier::new(2);
  let run = || {
    let db = Database::open_as(path, &actor.to_string());
    gate.wait();
    operation(&mut db.unwrap())
  };
  std::thread::scope(|scope| {
    let first = scope.spawn(run);
    let second = scope.spawn(run);
    [first.join().unwrap(), second.join().unwrap()]
  })
}
