//! Geometry construction, `GeoJSON` and planar predicates.

use rhizome::geometry::{Geometry, LineString, Polygon, Position};
use serde_json::{Value, json};

#[track_caller]
#[allow(clippy::unwrap_used)]
fn geometry(value: Value) -> Geometry {
  serde_json::from_value(value).unwrap()
}

fn rect(x: i32, y: i32, right: i32, top: i32) -> Value {
  json!({"type":"Polygon","coordinates":[[[x,y],[right,y],[right,top],[x,top],[x,y]]]})
}

#[test]
fn round_trips_all_geometry_types_and_preserves_altitude() {
  let value = json!({"type":"GeometryCollection","geometries":[
      {"type":"Point","coordinates":[5,6,120]},
      {"type":"MultiPoint","coordinates":[[1,2],[3,4]]},
      {"type":"LineString","coordinates":[[0,0],[1,1]]},
      {"type":"MultiLineString","coordinates":[[[1,1],[2,2]],[[3,3],[4,4]]]},
      rect(0,0,10,10),
      {"type":"MultiPolygon","coordinates":[[], [[[0,0],[1,0],[1,1],[0,0]]]]},
      {"type":"GeometryCollection","geometries":[]}
  ]});
  let parsed = geometry(value.clone());
  let encoded = serde_json::to_value(&parsed).unwrap();
  assert_eq!(geometry(encoded), parsed);
  assert_eq!(
    serde_json::to_value(parsed).unwrap()["geometries"][0]["coordinates"],
    json!([5.0, 6.0, 120.0])
  );
}

#[test]
fn rejects_bad_positions_lines_and_rings() {
  assert!(Position::new(0.0, f64::NAN, None).is_none());
  for value in [
    json!({"type":"Point","coordinates":[10]}),
    json!({"type":"Point","coordinates":[10,91]}),
    json!({"type":"Point"}),
    json!({"type":"MultiPoint","coordinates":[10,20]}),
    json!({"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,1]]]}),
    json!({"type":"Polygon","coordinates":[[[0,0],[1,0],[0,0]]]}),
    json!({"type":"MultiPolygon","coordinates":[[[]]]}),
    json!({"type":"Unknown","coordinates":[]}),
    json!({"type":"GeometryCollection","geometries":[null]}),
    json!({"type":"Point","coordinates":[181,0]}),
    json!({"type":"Point","coordinates":[0,"1"]}),
    json!({"type":"Point","coordinates":[0,1,2,3]}),
    json!({"type":"LineString","coordinates":[[1,2]]}),
    json!({"type":"MultiLineString","coordinates":[[]]}),
    json!({"type":"Polygon","coordinates":[[]]}),
    json!({"type":"Polygon","coordinates":[[[0,0,1],[1,0],[0,1],[0,0,2]]]}),
    json!({"type":"GeometryCollection","coordinates":[]}),
    json!({"type":"Feature","geometry":null}),
  ] {
    assert!(serde_json::from_value::<Geometry>(value).is_err());
  }
}

#[test]
fn distinguishes_boundary_contact_overlap_and_containment() {
  let square = geometry(rect(0, 0, 10, 10));
  let touching = geometry(rect(10, 0, 20, 10));
  let overlap = geometry(rect(5, 5, 15, 15));
  assert!(square.intersects(&touching));
  assert!(square.is_neighbor(&touching));
  assert!(!square.interior_intersects(&touching));
  assert!(square.interior_intersects(&overlap));
  assert!(!square.is_neighbor(&overlap));
  assert!(square.contains(&square));

  let edge = geometry(json!({"type":"Point","coordinates":[0,5,123]}));
  assert!(square.is_neighbor(&edge));
  assert!(!square.contains(&edge));
}

#[test]
fn nested_collections_contain_through_their_union() {
  let collection = geometry(json!({"type":"GeometryCollection","geometries":[
      rect(0,0,6,10),
      {"type":"GeometryCollection","geometries":[rect(4,0,10,10)]},
      {"type":"Point","coordinates":[20,20]}
  ]}));
  let line = geometry(json!({"type":"LineString","coordinates":[[2,5],[8,5]]}));
  assert!(collection.contains(&line));
  assert!(collection.interior_intersects(&line));
}

#[test]
fn checks_topology_separately_from_construction() {
  let bowtie = geometry(
    json!({"type":"Polygon","coordinates":[[[0,0],[2,2],[2,0],[0,2],[0,0]]]}),
  );
  assert!(!bowtie.is_valid());
  let empty = geometry(json!({"type":"MultiPolygon","coordinates":[[]]}));
  assert!(empty.is_valid());
  assert!(!empty.intersects(&empty));

  let point = geometry(json!({"type":"Point","coordinates":[1,1,50]}));
  let collapsed =
    geometry(json!({"type":"LineString","coordinates":[[1,1,25],[1,1,150]]}));
  assert!(!collapsed.is_valid());
  assert!(collapsed.contains(&point));
}

#[test]
fn holes_exclude_interiors_and_allow_boundary_contact() {
  let shape = geometry(json!({"type":"Polygon","coordinates":[
      [[0,0],[10,0],[10,10],[0,10],[0,0]],
      [[3,3],[7,3],[7,7],[3,7],[3,3]]
  ]}));
  let hole = geometry(json!({"type":"Point","coordinates":[5,5]}));
  let rim = geometry(json!({"type":"Point","coordinates":[3,5]}));
  assert!(shape.is_valid());
  assert!(!shape.intersects(&hole));
  assert!(shape.is_neighbor(&rim));
  assert!(!shape.contains(&rim));
  assert!(!shape.contains(&geometry(rect(2, 2, 8, 8))));

  let mixed = Geometry::GeometryCollection {
    geometries: vec![shape.clone(), hole.clone()],
  };
  assert!(mixed.contains(&hole));
  assert!(mixed.contains(&shape));
  assert!(!mixed.contains(&geometry(rect(0, 0, 10, 10))));
}

#[test]
fn collection_union_accepts_opposite_ring_winding() {
  let collection = geometry(json!({"type":"GeometryCollection","geometries":[
      rect(0,0,6,10),
      {"type":"Polygon","coordinates":[[[4,0],[4,10],[10,10],[10,0],[4,0]]]}
  ]}));
  assert!(collection.contains(&geometry(rect(2, 2, 8, 8))));
}

#[test]
fn longitude_is_planar_across_the_antimeridian() {
  let line =
    geometry(json!({"type":"LineString","coordinates":[[179,0],[-179,0]]}));
  let greenwich = geometry(json!({"type":"Point","coordinates":[0,0]}));
  let antimeridian = geometry(json!({"type":"Point","coordinates":[180,0]}));
  assert!(line.contains(&greenwich));
  assert!(!line.intersects(&antimeridian));
}

#[allow(clippy::unwrap_used)]
fn coordinates(kind: &str, raw: &str) -> Geometry {
  geometry(
    json!({"type": kind, "coordinates": serde_json::from_str::<Value>(raw).unwrap()}),
  )
}

fn point(x: f64, y: f64) -> Geometry {
  geometry(json!({"type":"Point","coordinates":[x,y]}))
}

fn collection<const N: usize>(geometries: [Geometry; N]) -> Geometry {
  Geometry::GeometryCollection {
    geometries: Vec::from(geometries),
  }
}

fn with_hole() -> Geometry {
  coordinates(
    "Polygon",
    "[[[0,0],[10,0],[10,10],[0,10],[0,0]],[[3,3],[3,7],[7,7],[7,3],[3,3]]]",
  )
}

#[test]
fn contains_accepts_an_interior_point_and_polygon_but_is_directional() {
  let square = geometry(rect(0, 0, 10, 10));
  let inside = geometry(rect(2, 2, 4, 4));
  assert!(square.contains(&point(5.0, 5.0)));
  assert!(square.contains(&inside));
  assert!(!inside.contains(&square));
  assert!(square.intersects(&inside));
  assert!(inside.intersects(&square));
}

#[test]
fn disjoint_geometries_neither_contain_nor_intersect_one_another() {
  let square = geometry(rect(0, 0, 10, 10));
  let outside = geometry(rect(20, 20, 30, 30));
  assert!(!square.contains(&outside));
  assert!(!square.intersects(&outside));
  assert!(!outside.intersects(&square));
}

#[test]
fn overlapping_polygons_intersect_without_containing_each_other() {
  let square = geometry(rect(0, 0, 10, 10));
  let overlapping =
    coordinates("Polygon", "[[[5,5],[15,5],[15,15],[5,15],[5,5]]]");
  assert!(square.intersects(&overlapping));
  assert!(overlapping.intersects(&square));
  assert!(!square.contains(&overlapping));
  assert!(!overlapping.contains(&square));
}

#[test]
fn points_on_a_polygon_edge_or_vertex_intersect_but_are_not_contained() {
  let square = geometry(rect(0, 0, 10, 10));
  for boundary in [point(0.0, 5.0), point(0.0, 0.0)] {
    assert!(!square.contains(&boundary));
    assert!(square.intersects(&boundary));
    assert!(boundary.intersects(&square));
  }
}

#[test]
fn polygons_touching_at_an_edge_or_a_vertex_intersect_without_containment() {
  let square = geometry(rect(0, 0, 10, 10));
  for touching in [
    coordinates("Polygon", "[[[10,0],[20,0],[20,10],[10,10],[10,0]]]"),
    coordinates("Polygon", "[[[10,10],[20,10],[20,20],[10,20],[10,10]]]"),
  ] {
    assert!(square.intersects(&touching));
    assert!(!square.contains(&touching));
  }
}

#[test]
fn a_line_on_a_polygon_boundary_intersects_but_is_not_contained() {
  let square = geometry(rect(0, 0, 10, 10));
  let edge = coordinates("LineString", "[[0,2],[0,8]]");
  assert!(square.intersects(&edge));
  assert!(!square.contains(&edge));
}

#[test]
fn a_line_with_boundary_endpoints_and_an_interior_segment_is_contained() {
  let square = geometry(rect(0, 0, 10, 10));
  let crossing_interior = coordinates("LineString", "[[0,5],[10,5]]");
  assert!(square.contains(&crossing_interior));
  assert!(square.intersects(&crossing_interior));
}

#[test]
fn polygon_holes_exclude_points_and_polygons_from_containment_and_intersection()
{
  let with_hole = with_hole();
  for in_hole in [
    point(5.0, 5.0),
    coordinates("Polygon", "[[[4,4],[6,4],[6,6],[4,6],[4,4]]]"),
  ] {
    assert!(!with_hole.contains(&in_hole));
    assert!(!with_hole.intersects(&in_hole));
    assert!(!in_hole.intersects(&with_hole));
  }
  assert!(with_hole.contains(&point(1.0, 1.0)));
}

#[test]
fn a_hole_boundary_intersects_but_is_not_contained() {
  let with_hole = with_hole();
  assert!(with_hole.intersects(&point(3.0, 5.0)));
  assert!(!with_hole.contains(&point(3.0, 5.0)));
}

#[test]
fn a_polygon_spanning_a_hole_is_not_contained_even_when_all_its_vertices_are_inside()
 {
  let with_hole = with_hole();
  let spanning = coordinates("Polygon", "[[[2,2],[8,2],[8,8],[2,8],[2,2]]]");
  assert!(!with_hole.contains(&spanning));
  assert!(with_hole.intersects(&spanning));
}

#[test]
fn containment_checks_whole_segments_rather_than_just_their_endpoints() {
  let concave = coordinates(
    "Polygon",
    "[[[0,0],[6,0],[6,6],[4,6],[4,2],[2,2],[2,6],[0,6],[0,0]]]",
  );
  let bridging = coordinates("LineString", "[[1,5],[5,5]]");
  assert!(concave.contains(&point(1.0, 5.0)));
  assert!(concave.contains(&point(5.0, 5.0)));
  assert!(!concave.contains(&bridging));
  assert!(concave.intersects(&bridging));
}

#[test]
fn overlapping_bounding_boxes_alone_do_not_imply_an_intersection() {
  let triangle = coordinates("Polygon", "[[[0,0],[10,0],[0,10],[0,0]]]");
  assert!(!triangle.intersects(&point(8.0, 8.0)));
  assert!(!triangle.contains(&point(8.0, 8.0)));
}

#[test]
fn crossing_lines_intersect_even_when_none_of_their_endpoints_coincide() {
  let horizontal = coordinates("LineString", "[[0,5],[10,5]]");
  let vertical = coordinates("LineString", "[[5,0],[5,10]]");
  assert!(horizontal.intersects(&vertical));
  assert!(vertical.intersects(&horizontal));
  assert!(!horizontal.contains(&vertical));
}

#[test]
fn collinear_lines_distinguish_containment_overlap_and_touching_endpoints() {
  let line = coordinates("LineString", "[[0,0],[10,0]]");
  let segment = coordinates("LineString", "[[2,0],[8,0]]");
  let overlap = coordinates("LineString", "[[5,0],[15,0]]");
  let touching = coordinates("LineString", "[[10,0],[15,0]]");
  assert!(line.contains(&segment));
  assert!(line.intersects(&overlap));
  assert!(!line.contains(&overlap));
  assert!(line.intersects(&touching));
  assert!(!line.contains(&touching));
  assert!(!line.contains(&point(0.0, 0.0)));
  assert!(line.contains(&point(5.0, 0.0)));
}

#[test]
fn equal_points_contain_and_intersect_each_other_while_distinct_points_do_not()
{
  let first = point(1.0, 2.0);
  assert!(first.contains(&point(1.0, 2.0)));
  assert!(first.intersects(&point(1.0, 2.0)));
  assert!(!first.contains(&point(2.0, 1.0)));
  assert!(!first.intersects(&point(2.0, 1.0)));
}

#[test]
fn spatial_predicates_ignore_altitude() {
  let lower = coordinates("Point", "[1,2,0]");
  let upper = coordinates("Point", "[1,2,100]");
  assert!(lower.contains(&upper));
  assert!(lower.intersects(&upper));
}

#[test]
fn zero_length_lines_are_treated_as_points() {
  let collapsed = coordinates("LineString", "[[1,2],[1,2]]");
  assert!(collapsed.contains(&point(1.0, 2.0)));
  assert!(point(1.0, 2.0).contains(&collapsed));
  assert!(collapsed.intersects(&point(1.0, 2.0)));
  assert!(!collapsed.intersects(&point(1.0, 3.0)));
}

#[test]
fn multipoints_require_all_points_for_containment_and_any_point_for_intersection()
 {
  let square = geometry(rect(0, 0, 10, 10));
  let all_inside = coordinates("MultiPoint", "[[1,1],[2,2]]");
  let partly_inside = coordinates("MultiPoint", "[[1,1],[20,20]]");
  assert!(square.contains(&all_inside));
  assert!(!square.contains(&partly_inside));
  assert!(square.intersects(&partly_inside));
  assert!(partly_inside.intersects(&square));
  assert!(all_inside.contains(&point(1.0, 1.0)));
}

#[test]
fn multilines_require_all_segments_for_containment_and_any_segment_for_intersection()
 {
  let square = geometry(rect(0, 0, 10, 10));
  let all_inside =
    coordinates("MultiLineString", "[[[1,1],[2,2]],[[3,3],[4,4]]]");
  let partly_inside =
    coordinates("MultiLineString", "[[[1,1],[2,2]],[[20,20],[30,30]]]");
  assert!(square.contains(&all_inside));
  assert!(!square.contains(&partly_inside));
  assert!(square.intersects(&partly_inside));
  assert!(partly_inside.intersects(&square));
  assert!(all_inside.contains(&point(1.5, 1.5)));
}

#[test]
fn multipolygons_consider_every_polygon_and_preserve_gaps_between_them() {
  let square = geometry(rect(0, 0, 10, 10));
  let multi = coordinates(
    "MultiPolygon",
    "[[[[0,0],[4,0],[4,4],[0,4],[0,0]]],[[[6,0],[10,0],[10,4],[6,4],[6,0]]]]",
  );
  assert!(multi.is_valid());
  assert!(multi.contains(&coordinates("MultiPoint", "[[2,2],[8,2]]")));
  assert!(multi.intersects(&point(8.0, 2.0)));
  assert!(!multi.intersects(&point(5.0, 2.0)));
  assert!(!multi.contains(&coordinates("LineString", "[[2,2],[8,2]]")));
  assert!(square.intersects(&multi));
}

#[test]
fn nested_mixed_geometry_collections_work_as_both_predicate_operands() {
  let square = geometry(rect(0, 0, 10, 10));
  let inside = geometry(rect(2, 2, 4, 4));
  let mixed = collection([
    point(20.0, 20.0),
    collection([
      inside.clone(),
      coordinates("LineString", "[[30,30],[40,40]]"),
    ]),
  ]);
  assert!(mixed.contains(&inside));
  assert!(mixed.intersects(&square));
  assert!(square.intersects(&mixed));
  assert!(!square.contains(&mixed));
  assert!(!mixed.contains(&square));
}

#[test]
fn geometry_collections_use_union_semantics_rather_than_requiring_one_member_to_contain_the_target()
 {
  let square = geometry(rect(0, 0, 10, 10));
  let left = coordinates("Polygon", "[[[0,0],[6,0],[6,10],[0,10],[0,0]]]");
  let right = coordinates("Polygon", "[[[4,0],[10,0],[10,10],[4,10],[4,0]]]");
  let combined = collection([left.clone(), collection([right.clone()])]);
  let spanning = coordinates("LineString", "[[2,5],[8,5]]");
  assert!(!left.contains(&spanning));
  assert!(!right.contains(&spanning));
  assert!(combined.contains(&spanning));
  assert!(combined.intersects(&spanning));
  assert!(square.contains(&combined));
}

#[test]
fn unrelated_points_inside_polygon_holes_do_not_prevent_collection_containment()
{
  let square = geometry(rect(0, 0, 10, 10));
  let with_hole = with_hole();
  let mixed = collection([
    with_hole.clone(),
    point(5.0, 5.0),
    coordinates("MultiPoint", "[[4,4],[20,20]]"),
  ]);
  assert!(mixed.contains(&with_hole));
  assert!(!mixed.contains(&square));
  assert!(mixed.contains(&point(5.0, 5.0)));
}

#[test]
fn containment_retains_point_components_required_by_a_mixed_target_collection()
{
  let square = geometry(rect(0, 0, 10, 10));
  let inside = geometry(rect(2, 2, 4, 4));
  let source = collection([
    square.clone(),
    coordinates("MultiPoint", "[[20,20],[30,30]]"),
  ]);
  assert!(source.contains(&collection([inside.clone(), point(20.0, 20.0)])));
  assert!(!source.contains(&collection([inside, point(40.0, 40.0)])));
}

#[test]
fn empty_geometries_neither_contain_nor_intersect_anything_including_other_empty_geometries()
 {
  let square = geometry(rect(0, 0, 10, 10));
  let empties = [
    coordinates("MultiPoint", "[]"),
    coordinates("MultiLineString", "[]"),
    coordinates("Polygon", "[]"),
    coordinates("MultiPolygon", "[]"),
    coordinates("MultiPolygon", "[[]]"),
    collection([]),
    collection([collection([]), coordinates("Polygon", "[]")]),
  ];
  for empty in &empties {
    assert!(!empty.contains(&square));
    assert!(!square.contains(empty));
    assert!(!empty.intersects(&square));
    assert!(!square.intersects(empty));
    for other in &empties {
      assert!(!empty.contains(other));
      assert!(!empty.intersects(other));
    }
  }
}

#[test]
fn nonempty_geometries_contain_and_intersect_themselves() {
  let square = geometry(rect(0, 0, 10, 10));
  let with_hole = with_hole();
  for value in [
    point(1.0, 1.0),
    square.clone(),
    with_hole,
    coordinates("LineString", "[[0,0],[10,10]]"),
    coordinates("MultiPoint", "[[1,1],[2,2]]"),
    coordinates("MultiLineString", "[[[0,0],[1,1]],[[2,2],[3,3]]]"),
    coordinates("MultiPolygon", "[[[[0,0],[1,0],[1,1],[0,1],[0,0]]]]"),
    collection([square, point(20.0, 20.0)]),
  ] {
    assert!(value.contains(&value));
    assert!(value.intersects(&value));
  }
}

#[test]
fn neighbors_share_a_boundary_without_intersecting_interiors() {
  let square = geometry(rect(0, 0, 10, 10));
  let inside = geometry(rect(2, 2, 4, 4));
  let outside = geometry(rect(20, 20, 30, 30));
  let with_hole = with_hole();
  let edge = coordinates("Polygon", "[[[10,0],[20,0],[20,10],[10,10],[10,0]]]");
  let vertex =
    coordinates("Polygon", "[[[10,10],[20,10],[20,20],[10,20],[10,10]]]");
  let overlap = coordinates("Polygon", "[[[5,5],[15,5],[15,15],[5,15],[5,5]]]");
  for other in [
    edge.clone(),
    vertex,
    point(0.0, 5.0),
    coordinates("LineString", "[[0,2],[0,8]]"),
  ] {
    assert!(square.is_neighbor(&other));
    assert!(other.is_neighbor(&square));
  }
  for other in [
    inside.clone(),
    overlap,
    outside,
    square.clone(),
    coordinates("Polygon", "[]"),
  ] {
    assert!(!square.is_neighbor(&other));
    assert!(!other.is_neighbor(&square));
  }
  assert!(with_hole.is_neighbor(&point(3.0, 5.0)));
  assert!(!point(1.0, 1.0).is_neighbor(&point(1.0, 1.0)));
  assert!(!collection([edge, inside]).is_neighbor(&square));
}

#[test]
fn constructors_reject_short_lines_and_invalid_polygon_rings() {
  let first = Position::new(10.0, 20.0, None).unwrap();
  let second = Position::new(11.0, 21.0, None).unwrap();
  let third = Position::new(12.0, 20.0, None).unwrap();
  let open_ring = vec![first, second, third];
  let closed_ring = vec![first, second, third, first];

  assert!(LineString::new(vec![]).is_none());
  assert!(LineString::new(vec![first]).is_none());
  assert!(Polygon::new(vec![open_ring.clone()]).is_none());
  assert!(Polygon::new(vec![vec![first; 3]]).is_none());
  assert!(Polygon::new(vec![closed_ring.clone(), open_ring]).is_none());
  assert!(Polygon::new(vec![vec![], closed_ring]).is_none());
  assert!(Polygon::new(vec![]).is_some());
}

#[test]
fn position_validates_each_ordinate() {
  for longitude in [-180.0, 180.0] {
    for latitude in [-90.0, 90.0] {
      assert!(Position::new(longitude, latitude, None).is_some());
    }
  }
  for longitude in [-180.0001, 180.0001] {
    assert!(Position::new(longitude, 0.0, None).is_none());
  }
  for latitude in [-90.0001, 90.0001] {
    assert!(Position::new(0.0, latitude, None).is_none());
  }
  for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
    assert!(Position::new(invalid, 0.0, None).is_none());
    assert!(Position::new(0.0, invalid, None).is_none());
    assert!(Position::new(0.0, 0.0, Some(invalid)).is_none());
  }
}

#[test]
fn position_codec_preserves_ordinate_order_and_optional_altitude() {
  for (position, expected) in [
    (
      Position::new(120.0, -30.0, None).unwrap(),
      json!([120.0, -30.0]),
    ),
    (
      Position::new(10.0, 20.0, Some(30.0)).unwrap(),
      json!([10.0, 20.0, 30.0]),
    ),
  ] {
    let encoded = serde_json::to_value(position).unwrap();
    assert_eq!(encoded, expected);
    let decoded: Position = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.ordinates(), position.ordinates());
  }
}

#[test]
fn empty_and_nonempty_geometries_round_trip_as_individual_objects() {
  for value in [
    json!({"type":"Point","coordinates":[10.0,20.0]}),
    json!({"type":"MultiPoint","coordinates":[]}),
    json!({"type":"LineString","coordinates":[[10.0,20.0],[10.0,20.0]]}),
    json!({"type":"MultiLineString","coordinates":[]}),
    json!({"type":"Polygon","coordinates":[[[10.0,20.0],[11.0,21.0],[12.0,20.0],[10.0,20.0]],[[10.0,20.0],[11.0,21.0],[12.0,20.0],[10.0,20.0]]]}),
    json!({"type":"Polygon","coordinates":[]}),
    json!({"type":"MultiPolygon","coordinates":[[[[10.0,20.0],[11.0,21.0],[12.0,20.0],[10.0,20.0]]]]}),
    json!({"type":"MultiPolygon","coordinates":[]}),
    json!({"type":"GeometryCollection","geometries":[]}),
  ] {
    let decoded = geometry(value.clone());
    assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
    assert_eq!(geometry(value), decoded);
  }
}
