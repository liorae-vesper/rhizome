//! Exact harvest yield conversions and farm-scoped harvest actions.

use bigdecimal::BigDecimal;
use rhizome::{
  cycle::Planting,
  farm::{Area, UnitOfArea},
  harvest::{
    ConversionError, HarvestDetails, HarvestError, UnitOfYield, Yield,
  },
  plot::{PlotDetails, PlotStatus},
  species::SpeciesNames,
};
use uuid::Uuid;

#[path = "support/farm.rs"]
mod fixture;
use fixture::{rectangle, setup};

#[test]
fn converts_only_exact_yields_within_the_same_dimension() {
  let weight =
    Yield::new("1.25".parse().unwrap(), UnitOfYield::Kilograms).unwrap();
  let grams = weight.convert_to(UnitOfYield::Grams).unwrap();
  assert_eq!(grams.amount(), &BigDecimal::from(1250));
  assert_eq!(
    weight.convert_to(UnitOfYield::Liters),
    Err(ConversionError::IncompatibleUnits)
  );
  let one = Yield::new(BigDecimal::from(1), UnitOfYield::Units).unwrap();
  assert_eq!(
    one.convert_to(UnitOfYield::Dozens),
    Err(ConversionError::NonTerminatingDecimal)
  );
  let twelve = Yield::new(BigDecimal::from(12), UnitOfYield::Units).unwrap();
  assert_eq!(
    twelve.convert_to(UnitOfYield::Dozens).unwrap().amount(),
    &BigDecimal::from(1)
  );
  assert!(Yield::new(BigDecimal::from(0), UnitOfYield::Units).is_none());
}

#[test]
fn harvests_preserve_exact_amounts_enforce_periods_and_protect_allocations() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, actor, farm, other) = setup(&dir.path().join("harvests.sqlite"));
  let plot = db
    .register_plot(
      actor,
      farm,
      PlotDetails::new(
        "North",
        vec![],
        Area::new(1.0, UnitOfArea::Acres).unwrap(),
        PlotStatus::Active,
      )
      .unwrap(),
    )
    .unwrap()
    .id;
  let species = db
    .register_species(
      actor,
      farm,
      SpeciesNames::new("Wheat", "Triticum").unwrap(),
    )
    .unwrap()
    .id;
  let started = "2026-01-01T00:00:00Z".parse().unwrap();
  let finished = "2026-01-03T00:00:00Z".parse().unwrap();
  let cycle = db
    .plant(
      actor,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(0, 2),
        at: started,
      },
      false,
    )
    .unwrap()
    .id;
  let amount: BigDecimal =
    "0.123456789012345678901234567890123456789".parse().unwrap();
  let details = HarvestDetails {
    yield_amount: Yield::new(amount.clone(), UnitOfYield::Kilograms).unwrap(),
    harvested_at: started,
  };
  let early = HarvestDetails {
    harvested_at: "2025-12-31T23:59:59Z".parse().unwrap(),
    ..details.clone()
  };
  assert!(matches!(
    db.register_harvest(actor, farm, cycle, early),
    Err(HarvestError::OutsidePeriod)
  ));
  let harvest = db
    .register_harvest(actor, farm, cycle, details.clone())
    .unwrap();
  assert_eq!(
    db.get_harvest(actor, farm, harvest.id)
      .unwrap()
      .details
      .yield_amount
      .amount(),
    &amount
  );
  assert!(matches!(
    db.get_harvest(actor, other, harvest.id),
    Err(HarvestError::NotFound)
  ));
  assert_eq!(
    db.list_harvests(actor, farm, Some(cycle), 1, None).unwrap(),
    (vec![harvest.clone()], None)
  );
  db.finish_cycle(actor, farm, cycle, finished).unwrap();
  assert!(matches!(
    db.register_harvest(actor, farm, cycle, details.clone()),
    Err(HarvestError::InactiveCycle)
  ));
  let revision = HarvestDetails {
    harvested_at: finished,
    ..details
  };
  db.edit_harvest(actor, farm, &harvest, &revision).unwrap();
  assert!(matches!(
    db.edit_harvest(actor, farm, &harvest, &revision),
    Err(HarvestError::Conflict)
  ));
  let updated = db.get_harvest(actor, farm, harvest.id).unwrap();
  db.connection().execute("INSERT INTO stock_items (id, farm_id, name, unit, kind, harvest_id, capacity) VALUES (?1, ?2, 'Lot', 'Kilograms', 'Harvest', ?3, '0.1')",
    [Uuid::now_v7().to_string(), farm.to_string(), harvest.id.to_string()]).unwrap();
  assert!(matches!(
    db.edit_harvest(actor, farm, &updated, &revision),
    Err(HarvestError::HasLots)
  ));
  assert!(matches!(
    db.delete_harvest(actor, farm, harvest.id),
    Err(HarvestError::HasLots)
  ));
}
