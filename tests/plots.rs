//! Farm-scoped plot actions and lifecycle rules.

use rhizome::{
  farm::{Area, UnitOfArea},
  geometry::Geometry,
  plot::{PlotDetails, PlotError, PlotStatus},
};
use uuid::Uuid;

#[path = "support/farm.rs"]
mod fixture;
use fixture::{rectangle, setup};

#[test]
fn plot_actions_scope_reads_and_preserve_unedited_fields() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("plots.sqlite");
  let (mut db, owner, farm, other) = setup(&path);
  let area = Area::new(1.0, UnitOfArea::Acres).unwrap();
  let details = PlotDetails::new(
    " North ",
    vec![rectangle(0, 10)],
    area,
    PlotStatus::Active,
  )
  .unwrap();
  let plot = db.register_plot(owner, farm, details.clone()).unwrap();
  assert_eq!(plot.details.name(), "North");
  assert!(matches!(
    db.get_plot(owner, other, plot.id),
    Err(PlotError::NotFound)
  ));
  db.rest_plot(owner, farm, plot.id).unwrap();
  let (resting, cursor) = db
    .list_plots(owner, farm, Some(PlotStatus::Resting), 1, None)
    .unwrap();
  assert_eq!(resting[0].id, plot.id);
  assert!(cursor.is_none());
  assert!(matches!(
    db.edit_plot(owner, farm, &plot, &details),
    Err(PlotError::Conflict)
  ));
  db.demark_plot(owner, farm, plot.id).unwrap();
  let area = Area::new(2.0, UnitOfArea::Hectares).unwrap();
  db.remeasure_plot(owner, farm, plot.id, area).unwrap();
  db.activate_plot(owner, farm, plot.id).unwrap();
  let measured = db.get_plot(owner, farm, plot.id).unwrap();
  assert_eq!(measured.details.name(), "North");
  assert_eq!(measured.details.boundary(), []);
  assert_eq!(measured.details.area(), area);
  assert_eq!(measured.details.status(), PlotStatus::Active);
  db.edit_plot(owner, farm, &measured, &details).unwrap();
  assert_eq!(db.get_plot(owner, farm, plot.id).unwrap().details, details);
  db.delete_plot(owner, farm, plot.id).unwrap();
  assert!(matches!(
    db.get_plot(owner, farm, plot.id),
    Err(PlotError::NotFound)
  ));
}

#[test]
fn unfinished_cycles_block_marking_outside_their_land_and_deleting_a_plot() {
  let dir = tempfile::tempdir().unwrap();
  let (mut db, owner, farm, _) = setup(&dir.path().join("plots.sqlite"));
  let area = Area::new(1.0, UnitOfArea::Acres).unwrap();
  let details =
    PlotDetails::new("North", vec![], area, PlotStatus::Active).unwrap();
  let plot = db.register_plot(owner, farm, details).unwrap();
  let species = Uuid::now_v7();
  db.connection().execute("INSERT INTO species (id, common_name, scientific_name) VALUES (?1, 'Wheat', 'Triticum')", [species.to_string()]).unwrap();
  let land = serde_json::to_string(&Geometry::Polygon {
    coordinates: rectangle(2, 4),
  })
  .unwrap();
  db.connection().execute("INSERT INTO cycles (id, plot_id, species_id, occupied_land) VALUES (?1, ?2, ?3, ?4)",
    [Uuid::now_v7().to_string(), plot.id.to_string(), species.to_string(), land]).unwrap();
  assert!(matches!(
    db.mark_plot(owner, farm, plot.id, &[rectangle(5, 8)]),
    Err(PlotError::LandOutsideBoundary)
  ));
  db.mark_plot(owner, farm, plot.id, &[rectangle(0, 10)])
    .unwrap();
  db.demark_plot(owner, farm, plot.id).unwrap();
  assert!(matches!(
    db.delete_plot(owner, farm, plot.id),
    Err(PlotError::HasDependents)
  ));
}
