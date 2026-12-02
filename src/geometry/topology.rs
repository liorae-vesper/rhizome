//! Converts validated geometry to planar shapes for topology checks and spatial predicates.

use geo::{
  Orient, Relate, Validation,
  algorithm::{orient::Direction, relate::IntersectionMatrix, unary_union},
};

use super::{Geometry, Polygon, Position};

/// Checks the original planar topology before predicate-specific normalization.
pub(super) fn is_valid(geometry: &Geometry) -> bool {
  convert(geometry, false).is_valid()
}

/// Builds a DE-9IM intersection matrix for the normalized planar operands.
pub(super) fn relate(left: &Geometry, right: &Geometry) -> IntersectionMatrix {
  convert(left, true).relate(&convert(right, true))
}

/// Maps longitude to x and latitude to y for planar topology.
fn coord(position: &Position) -> geo::Coord {
  geo::Coord {
    x: position.longitude,
    y: position.latitude,
  }
}

/// Converts validated positions into a planar line string in input order.
fn line(positions: &[Position]) -> geo::LineString {
  geo::LineString(positions.iter().map(coord).collect())
}

/// Converts the first ring to the exterior and subsequent rings to holes.
fn polygon(value: &Polygon) -> geo::Polygon {
  let mut rings = value.rings().iter().map(|ring| line(ring));
  geo::Polygon::new(
    rings
      .next()
      .unwrap_or_else(|| geo::LineString::new(Vec::new())),
    rings.collect(),
  )
}

/// Checks whether every position lies at the same planar coordinate.
fn collapsed(line: &geo::LineString) -> bool {
  line.0.windows(2).all(|pair| pair[0] == pair[1])
}

/// Converts nonempty polygon members into planar polygons.
fn polygons(values: &[Polygon]) -> impl Iterator<Item = geo::Polygon> {
  values
    .iter()
    .filter(|value| !value.rings().is_empty())
    .map(polygon)
}

/// Converts domain geometry and optionally normalizes collections and zero-length lines for predicates.
fn convert(value: &Geometry, for_predicate: bool) -> geo::Geometry {
  match value {
    Geometry::Point { coordinates } => geo::Point(coord(coordinates)).into(),
    Geometry::MultiPoint { coordinates } => geo::MultiPoint(
      coordinates
        .iter()
        .map(|point| geo::Point(coord(point)))
        .collect(),
    )
    .into(),
    Geometry::LineString { coordinates } => {
      let line = line(coordinates.positions());
      if for_predicate && collapsed(&line) {
        geo::Point(line.0[0]).into()
      } else {
        line.into()
      }
    }
    Geometry::MultiLineString { coordinates } => {
      let lines = coordinates.iter().map(|segment| line(segment.positions()));
      if for_predicate {
        let (points, lines): (Vec<_>, Vec<_>) = lines.partition(collapsed);
        let mut parts = vec![geo::MultiLineString(lines).into()];
        parts
          .extend(points.into_iter().map(|line| geo::Point(line.0[0]).into()));
        geo::Geometry::GeometryCollection(geo::GeometryCollection(parts))
      } else {
        geo::MultiLineString(lines.collect()).into()
      }
    }
    Geometry::Polygon { coordinates } => polygon(coordinates).into(),
    Geometry::MultiPolygon { coordinates } => {
      geo::MultiPolygon(polygons(coordinates).collect()).into()
    }
    Geometry::GeometryCollection { geometries } if for_predicate => {
      collection(geometries)
    }
    Geometry::GeometryCollection { geometries } => {
      geo::Geometry::GeometryCollection(geo::GeometryCollection(
        geometries
          .iter()
          .map(|member| convert(member, false))
          .collect(),
      ))
    }
  }
}

/// Unions polygonal coverage and retains other members for mixed-collection predicates.
fn collection(geometries: &[Geometry]) -> geo::Geometry {
  /// Recursively gathers polygonal and nonpolygonal members into separate lists.
  fn flatten(
    value: &Geometry,
    areas: &mut Vec<geo::Polygon>,
    others: &mut Vec<geo::Geometry>,
  ) {
    match value {
      Geometry::GeometryCollection { geometries } => {
        for member in geometries {
          flatten(member, areas, others);
        }
      }
      Geometry::Polygon { coordinates } if !coordinates.rings().is_empty() => {
        areas.push(polygon(coordinates));
      }
      Geometry::MultiPolygon { coordinates } => {
        areas.extend(polygons(coordinates));
      }
      _ => others.push(convert(value, true)),
    }
  }

  let mut areas = Vec::new();
  let mut others = Vec::new();
  for member in geometries {
    flatten(member, &mut areas, &mut others);
  }
  // Relate requires non-overlapping polygon interiors within each operand.
  match areas.as_slice() {
    [] => {}
    [only] => others.push(only.clone().into()),
    _ => {
      let oriented: Vec<_> = areas
        .iter()
        .map(|area| area.orient(Direction::Default))
        .collect();
      others.push(unary_union(&oriented).into());
    }
  }
  geo::Geometry::GeometryCollection(geo::GeometryCollection(others))
}
