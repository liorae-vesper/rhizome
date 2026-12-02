//! Crop cycle lifecycle and land-use actions.

use chrono::{DateTime, Utc};
use rhizome::{
  cycle::{
    CycleDetails, CycleError, CycleFilter, CyclePeriod, CycleStatus, Planting,
  },
  farm::{Area, UnitOfArea},
  plot::{PlotDetails, PlotStatus},
  species::SpeciesNames,
};
use uuid::Uuid;

#[path = "support/farm.rs"]
mod fixture;
use fixture::{rectangle, setup};

#[test]
fn cycle_changes_enforce_boundaries_intercropping_and_planting_status() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, owner, farm, other) = setup(&dir.path().join("cycles.sqlite"));
  let species = db
    .register_species(
      owner,
      farm,
      SpeciesNames::new("Wheat", "Triticum").unwrap(),
    )
    .unwrap()
    .id;
  let plot = db
    .register_plot(
      owner,
      farm,
      PlotDetails::new(
        "North",
        vec![rectangle(0, 10)],
        Area::new(1.0, UnitOfArea::Acres).unwrap(),
        PlotStatus::Resting,
      )
      .unwrap(),
    )
    .unwrap()
    .id;
  let start = at("2026-01-01T00:00:00Z");
  let planned = CyclePeriod::new(None, None).unwrap();
  let details = CycleDetails {
    species,
    occupied_land: rectangle(2, 5),
    period: planned,
  };
  let first = db
    .register_cycle(owner, farm, plot, details.clone(), true)
    .unwrap();
  assert!(matches!(
    db.get_cycle(owner, other, first.id),
    Err(CycleError::NotFound)
  ));
  assert!(matches!(
    db.plant(
      owner,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(8, 9),
        at: start
      },
      false
    ),
    Err(CycleError::RestingPlot)
  ));
  db.activate_plot(owner, farm, plot).unwrap();
  assert!(matches!(
    db.register_cycle(owner, farm, plot, details.clone(), false),
    Err(CycleError::Overlap)
  ));
  assert!(matches!(
    db.register_cycle(
      owner,
      farm,
      plot,
      CycleDetails {
        occupied_land: rectangle(9, 12),
        ..details.clone()
      },
      true
    ),
    Err(CycleError::OutsideBoundary)
  ));
  let second = db
    .plant(
      owner,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(3, 4),
        at: start,
      },
      true,
    )
    .unwrap();
  let (cycles, next) = db
    .list_cycles(
      owner,
      farm,
      CycleFilter {
        plot: Some(plot),
        species: Some(species),
        status: Some(CycleStatus::Active),
      },
      1,
      None,
    )
    .unwrap();
  assert_eq!(cycles, [second]);
  assert_eq!(next, None);
}

#[test]
fn finishing_checks_recorded_events_and_prevents_stale_edits() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, owner, farm, _) = setup(&dir.path().join("cycles.sqlite"));
  let species = db
    .register_species(
      owner,
      farm,
      SpeciesNames::new("Wheat", "Triticum").unwrap(),
    )
    .unwrap()
    .id;
  let plot = db
    .register_plot(
      owner,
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
  let start = at("2026-01-01T00:00:00Z");
  let end = at("2026-01-03T00:00:00Z");
  let cycle = db
    .plant(
      owner,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(2, 5),
        at: start,
      },
      false,
    )
    .unwrap();
  db.connection().execute("INSERT INTO activities (id, cycle_id, event, occurred_at) VALUES (?1, ?2, 'Measured growth', ?3)",
    [Uuid::now_v7().to_string(), cycle.id.to_string(), end.to_rfc3339()]).unwrap();
  assert!(matches!(
    db.finish_cycle(owner, farm, cycle.id, start),
    Err(CycleError::ExcludesRecord)
  ));
  db.finish_cycle(owner, farm, cycle.id, end).unwrap();
  assert!(matches!(
    db.edit_cycle(owner, farm, &cycle, &cycle.details),
    Err(CycleError::Conflict)
  ));
  assert_eq!(
    db.get_cycle(owner, farm, cycle.id)
      .unwrap()
      .details
      .period
      .status(),
    CycleStatus::Completed
  );
  assert!(matches!(
    db.delete_cycle(owner, farm, cycle.id),
    Err(CycleError::HasDependents)
  ));
  assert!(CyclePeriod::new(None, Some(end)).is_none());
  assert!(CyclePeriod::new(Some(end), Some(start)).is_none());
}

#[allow(clippy::unwrap_used)]
fn at(value: &str) -> DateTime<Utc> {
  value.parse().unwrap()
}

#[test]
fn cycles_can_share_edges_and_reuse_land_after_finish() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, owner, farm, _) = setup(&dir.path().join("cycles.sqlite"));
  let species = db
    .register_species(
      owner,
      farm,
      SpeciesNames::new("Wheat", "Triticum").unwrap(),
    )
    .unwrap()
    .id;
  let plot = db
    .register_plot(
      owner,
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
  let start = at("2026-01-01T00:00:00Z");
  let end = at("2026-01-02T00:00:00Z");
  let previous = db
    .register_cycle(
      owner,
      farm,
      plot,
      CycleDetails {
        species,
        occupied_land: rectangle(0, 3),
        period: CyclePeriod::new(Some(start), Some(end)).unwrap(),
      },
      false,
    )
    .unwrap();
  let adjacent = db
    .plant(
      owner,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(3, 6),
        at: start,
      },
      false,
    )
    .unwrap();
  let replacement = db
    .plant(
      owner,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(0, 3),
        at: at("2026-01-03T00:00:00Z"),
      },
      false,
    )
    .unwrap();
  let revised = CycleDetails {
    occupied_land: rectangle(0, 2),
    ..replacement.details.clone()
  };
  db.edit_cycle(owner, farm, &replacement, &revised).unwrap();
  assert_eq!(
    db.get_cycle(owner, farm, replacement.id).unwrap().details,
    revised
  );
  db.delete_cycle(owner, farm, adjacent.id).unwrap();
  assert!(matches!(
    db.get_cycle(owner, farm, adjacent.id),
    Err(CycleError::NotFound)
  ));
  assert_eq!(
    db.get_cycle(owner, farm, previous.id)
      .unwrap()
      .details
      .period
      .status(),
    CycleStatus::Completed
  );
}
