//! Shared fixture for a farm with a planted cycle.

use rhizome::{
  Database,
  cycle::Planting,
  farm::{Area, UnitOfArea},
  plot::{PlotDetails, PlotStatus},
  species::SpeciesNames,
};
use uuid::Uuid;

#[path = "farm.rs"]
mod farm;
use farm::rectangle;
pub use farm::setup;

#[allow(clippy::unwrap_used)]
pub fn planted_farm(path: &std::path::Path) -> (Database, Uuid, Uuid, Uuid) {
  let (mut db, actor, farm, _) = setup(path);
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
  let cycle = db
    .plant(
      actor,
      farm,
      plot,
      Planting {
        species,
        occupied_land: rectangle(0, 2),
        at: "2026-01-01T00:00:00Z".parse().unwrap(),
      },
      false,
    )
    .unwrap()
    .id;
  (db, actor, farm, cycle)
}
