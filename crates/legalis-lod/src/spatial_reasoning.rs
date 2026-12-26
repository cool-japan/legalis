//! Spatial reasoning for legal zones and geographic constraints.
//!
//! This module provides spatial reasoning capabilities for legal knowledge graphs,
//! including:
//! - Zone containment and overlap detection
//! - Regulatory applicability based on location
//! - Spatial conflict detection
//! - Zone hierarchy inference
//!
//! Relations are computed from the geometries, see [`crate::geometry`].

use crate::geometry::Shape;
use crate::geosparql::{Geometry, LegalZone, SpatialRelation};
use crate::iri::iri_ref;
use crate::{LodError, LodResult, RdfValue, Triple};
use std::collections::{HashMap, HashSet};

/// Spatial reasoning engine for legal zones
#[derive(Debug, Clone)]
pub struct SpatialReasoner {
    /// Base namespace for URIs
    base_ns: String,
    /// Legal zones indexed by URI
    zones: HashMap<String, LegalZone>,
    /// Cached spatial relationships
    relationships: Vec<SpatialRelationship>,
}

/// A spatial relationship between two features
#[derive(Debug, Clone, PartialEq)]
pub struct SpatialRelationship {
    /// Subject feature URI
    pub subject: String,
    /// Spatial relation type
    pub relation: SpatialRelation,
    /// Object feature URI
    pub object: String,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
}

impl SpatialReasoner {
    /// Creates a new spatial reasoner
    pub fn new(base_ns: impl Into<String>) -> Self {
        Self {
            base_ns: base_ns.into(),
            zones: HashMap::new(),
            relationships: Vec::new(),
        }
    }

    /// Adds a legal zone to the reasoner
    pub fn add_zone(&mut self, zone: LegalZone) {
        self.zones.insert(zone.uri.clone(), zone);
    }

    /// The zones in the order of their IRIs.
    fn sorted(&self) -> Vec<&LegalZone> {
        let mut zones: Vec<_> = self.zones.values().collect();
        zones.sort_by(|a, b| a.uri.cmp(&b.uri));
        zones
    }

    /// Finds all zones whose extent contains a location or has it on its
    /// border, ordered by IRI.
    ///
    /// A zone whose extent cannot be evaluated is left out.
    /// [`Self::try_zones_at_location`] reports it instead: use that where a
    /// missing zone would matter.
    pub fn zones_at_location(&self, lon: f64, lat: f64) -> Vec<&LegalZone> {
        let Ok(point) = Geometry::point(lon, lat).shape() else {
            return Vec::new();
        };
        self.sorted()
            .into_iter()
            .filter(|zone| covers(zone, &point).unwrap_or(false))
            .collect()
    }

    /// Finds all zones whose extent contains a location or has it on its
    /// border, ordered by IRI.
    ///
    /// # Errors
    ///
    /// The error names the zone whose extent is not a valid geometry or is
    /// in a reference system other than WGS 84.
    pub fn try_zones_at_location(&self, lon: f64, lat: f64) -> LodResult<Vec<&LegalZone>> {
        let point = Geometry::point(lon, lat).shape()?;
        let mut found = Vec::new();
        for zone in self.sorted() {
            if covers(zone, &point).map_err(|e| in_zone(zone, &e))? {
                found.push(zone);
            }
        }
        Ok(found)
    }

    /// Computes the spatial relationships between all zones, in place of
    /// those computed before.
    ///
    /// Pairs with an extent that cannot be evaluated get no relationship;
    /// [`Self::try_infer_relationships`] reports them instead.
    pub fn infer_relationships(&mut self) {
        let shapes: Vec<_> = self
            .sorted()
            .into_iter()
            .filter_map(|zone| Some((zone.uri.clone(), zone.extent.shape().ok()?)))
            .collect();
        self.relationships = pairs(&shapes)
            .filter_map(|(a, b)| relationship(a, b).ok().flatten())
            .collect();
    }

    /// Computes the spatial relationships between all zones, in place of
    /// those computed before.
    ///
    /// Zones that do not meet get no relationship, and one zone inside of
    /// another is always written as the inner one `Within` the outer one.
    /// The confidence is 1: the relation follows from the geometries.
    ///
    /// # Errors
    ///
    /// The error names the zone whose extent is not a valid geometry, or
    /// tells that two extents are in different reference systems. The
    /// relationships are not changed then.
    pub fn try_infer_relationships(&mut self) -> LodResult<()> {
        let mut shapes = Vec::with_capacity(self.zones.len());
        for zone in self.sorted() {
            let shape = zone.extent.shape().map_err(|e| in_zone(zone, &e))?;
            shapes.push((zone.uri.clone(), shape));
        }
        let mut found = Vec::new();
        for (a, b) in pairs(&shapes) {
            found.extend(relationship(a, b)?);
        }
        self.relationships = found;
        Ok(())
    }

    /// The relationships computed last.
    pub fn relationships(&self) -> &[SpatialRelationship] {
        &self.relationships
    }

    /// Finds zones that overlap with a given zone, after
    /// [`Self::infer_relationships`]
    pub fn find_overlapping_zones(&self, zone_uri: &str) -> Vec<&LegalZone> {
        self.relationships
            .iter()
            .filter(|r| {
                (r.subject == zone_uri || r.object == zone_uri)
                    && r.relation == SpatialRelation::Overlaps
            })
            .filter_map(|r| {
                let other_uri = if r.subject == zone_uri {
                    &r.object
                } else {
                    &r.subject
                };
                self.zones.get(other_uri)
            })
            .collect()
    }

    /// Finds zones contained within a given zone, after
    /// [`Self::infer_relationships`]
    pub fn find_contained_zones(&self, zone_uri: &str) -> Vec<&LegalZone> {
        self.relationships
            .iter()
            .filter(|r| r.object == zone_uri && r.relation == SpatialRelation::Within)
            .filter_map(|r| self.zones.get(&r.subject))
            .collect()
    }

    /// Detects spatial conflicts: zones of different types that overlap and
    /// have no regulation in common. A zone inside of another one is not
    /// reported, since a special rule for a part of an area is usual.
    ///
    /// These are candidates to look at; whether two regulations contradict
    /// each other is not decided from their IRIs. Needs
    /// [`Self::infer_relationships`] first.
    pub fn detect_conflicts(&self) -> Vec<ZoneConflict> {
        let mut conflicts = Vec::new();

        for rel in &self.relationships {
            if rel.relation == SpatialRelation::Overlaps
                && let (Some(zone_a), Some(zone_b)) =
                    (self.zones.get(&rel.subject), self.zones.get(&rel.object))
                && !zone_a.regulations.is_empty()
                && !zone_b.regulations.is_empty()
            {
                let common_regs: Vec<_> = zone_a
                    .regulations
                    .iter()
                    .filter(|r| zone_b.regulations.contains(r))
                    .collect();

                if common_regs.is_empty() && zone_a.zone_type != zone_b.zone_type {
                    conflicts.push(ZoneConflict {
                        zone_a: zone_a.uri.clone(),
                        zone_b: zone_b.uri.clone(),
                        conflict_type: ConflictType::OverlappingRegulations,
                        description: format!(
                            "Zones '{}' and '{}' overlap with different regulations",
                            zone_a.name, zone_b.name
                        ),
                    });
                }
            }
        }

        conflicts
    }

    /// Generates RDF triples for inferred relationships
    pub fn to_triples(&self) -> Vec<Triple> {
        let mut triples = Vec::new();

        for rel in &self.relationships {
            triples.push(Triple {
                subject: rel.subject.clone(),
                predicate: rel.relation.predicate(),
                object: RdfValue::Uri(rel.object.clone()),
            });

            // Add confidence as a reified statement if needed
            if rel.confidence < 1.0 {
                let stmt_uri = format!("{}statement/{}", self.base_ns, triples.len());
                triples.push(Triple {
                    subject: stmt_uri.clone(),
                    predicate: "rdf:type".to_string(),
                    object: RdfValue::Uri("rdf:Statement".to_string()),
                });
                triples.push(Triple {
                    subject: stmt_uri.clone(),
                    predicate: "rdf:subject".to_string(),
                    object: RdfValue::Uri(rel.subject.clone()),
                });
                triples.push(Triple {
                    subject: stmt_uri.clone(),
                    predicate: "rdf:predicate".to_string(),
                    object: RdfValue::Uri(rel.relation.predicate()),
                });
                triples.push(Triple {
                    subject: stmt_uri.clone(),
                    predicate: "rdf:object".to_string(),
                    object: RdfValue::Uri(rel.object.clone()),
                });
                triples.push(Triple {
                    subject: stmt_uri,
                    predicate: "legalis:confidence".to_string(),
                    object: RdfValue::TypedLiteral(
                        rel.confidence.to_string(),
                        "xsd:decimal".to_string(),
                    ),
                });
            }
        }

        triples
    }
}

type Placed = (String, Shape);

fn pairs(shapes: &[Placed]) -> impl Iterator<Item = (&Placed, &Placed)> {
    shapes
        .iter()
        .enumerate()
        .flat_map(|(i, a)| shapes[i + 1..].iter().map(move |b| (a, b)))
}

fn relationship(a: &Placed, b: &Placed) -> LodResult<Option<SpatialRelationship>> {
    let (inner, relation, outer) = match a.1.relation(&b.1)? {
        SpatialRelation::Disjoint => return Ok(None),
        SpatialRelation::Contains => (b, SpatialRelation::Within, a),
        relation => (a, relation, b),
    };
    Ok(Some(SpatialRelationship {
        subject: inner.0.clone(),
        relation,
        object: outer.0.clone(),
        confidence: 1.0,
    }))
}

fn covers(zone: &LegalZone, point: &Shape) -> LodResult<bool> {
    zone.extent
        .shape()?
        .relates(SpatialRelation::Intersects, point)
}

fn in_zone(zone: &LegalZone, error: &LodError) -> LodError {
    let text = format!("zone {}: {error}", zone.uri);
    if error.is_unsupported() {
        LodError::unsupported(text)
    } else {
        LodError::SerializationError(text)
    }
}

/// A spatial conflict between legal zones
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneConflict {
    /// First zone URI
    pub zone_a: String,
    /// Second zone URI
    pub zone_b: String,
    /// Type of conflict
    pub conflict_type: ConflictType,
    /// Human-readable description
    pub description: String,
}

/// Types of spatial conflicts
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictType {
    /// Overlapping zones with different regulations
    OverlappingRegulations,
    /// Contained zone with conflicting regulation
    ConflictingContainment,
    /// Gap in coverage (no applicable zone)
    CoverageGap,
}

/// Regulatory applicability checker
#[derive(Debug, Clone)]
pub struct RegulationApplicability {
    /// Base namespace
    #[allow(dead_code)]
    base_ns: String,
}

impl RegulationApplicability {
    /// Creates a new applicability checker
    pub fn new(base_ns: impl Into<String>) -> Self {
        Self {
            base_ns: base_ns.into(),
        }
    }

    /// Generates a SPARQL query to find applicable regulations at a location
    pub fn applicable_at_point(lon: f64, lat: f64) -> String {
        format!(
            r#"PREFIX geo: <http://www.opengis.net/ont/geosparql#>
PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
PREFIX legalis: <https://legalis.dev/ontology#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
PREFIX dcterms: <http://purl.org/dc/terms/>

SELECT ?zone ?zoneName ?regulation ?regulationTitle
WHERE {{
  ?zone a legalis:LegalZone .
  ?zone rdfs:label ?zoneName .
  ?zone geo:hasGeometry ?geom .
  ?geom geo:asWKT ?wkt .
  ?zone legalis:regulatedBy ?regulation .
  ?regulation dcterms:title ?regulationTitle .
  BIND ("POINT ({} {})"^^geo:wktLiteral AS ?point)
  # On the border counts, and a border is not contained.
  FILTER (geof:sfContains(?wkt, ?point) || geof:sfTouches(?wkt, ?point))
}}
"#,
            lon, lat
        )
    }

    /// Generates a query to find all regulations applicable in a jurisdiction
    pub fn regulations_in_jurisdiction(jurisdiction_uri: &str) -> String {
        format!(
            r#"PREFIX geo: <http://www.opengis.net/ont/geosparql#>
PREFIX legalis: <https://legalis.dev/ontology#>
PREFIX eli: <http://data.europa.eu/eli/ontology#>
PREFIX dcterms: <http://purl.org/dc/terms/>

SELECT DISTINCT ?regulation ?title
WHERE {{
  ?zone a legalis:LegalZone .
  ?zone eli:jurisdiction {} .
  ?zone legalis:regulatedBy ?regulation .
  ?regulation dcterms:title ?title .
}}
"#,
            iri_ref(jurisdiction_uri)
        )
    }

    /// Generates a query to find pairs of zones that share a part where
    /// different regulations apply. Every pair is returned once.
    pub fn overlapping_regulations() -> String {
        r#"PREFIX geo: <http://www.opengis.net/ont/geosparql#>
PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
PREFIX legalis: <https://legalis.dev/ontology#>

SELECT ?zone1 ?zone2 ?reg1 ?reg2
WHERE {
  ?zone1 a legalis:LegalZone .
  ?zone1 geo:hasGeometry/geo:asWKT ?wkt1 .
  ?zone1 legalis:regulatedBy ?reg1 .

  ?zone2 a legalis:LegalZone .
  ?zone2 geo:hasGeometry/geo:asWKT ?wkt2 .
  ?zone2 legalis:regulatedBy ?reg2 .

  FILTER (str(?zone1) < str(?zone2))
  FILTER (?reg1 != ?reg2)
  FILTER (geof:sfIntersects(?wkt1, ?wkt2) && !geof:sfTouches(?wkt1, ?wkt2))
}
"#
        .to_string()
    }
}

/// Zone hierarchy builder for inferring containment relationships
#[derive(Debug, Clone)]
pub struct ZoneHierarchy {
    /// Parent-child relationships
    containment: HashMap<String, Vec<String>>,
}

impl ZoneHierarchy {
    /// Creates a new zone hierarchy
    pub fn new() -> Self {
        Self {
            containment: HashMap::new(),
        }
    }

    /// Adds a containment relationship
    pub fn add_containment(&mut self, parent: impl Into<String>, child: impl Into<String>) {
        self.containment
            .entry(parent.into())
            .or_default()
            .push(child.into());
    }

    /// Gets all children of a zone
    pub fn children(&self, parent: &str) -> Vec<&String> {
        self.containment
            .get(parent)
            .map(|v| v.iter().collect())
            .unwrap_or_default()
    }

    /// Gets all descendants of a zone, each once; a cycle in the hierarchy
    /// ends the walk
    pub fn descendants(&self, parent: &str) -> Vec<String> {
        let mut result = Vec::new();
        let mut to_visit = vec![parent.to_string()];
        let mut seen = HashSet::from([parent.to_string()]);

        while let Some(current) = to_visit.pop() {
            for child in self.containment.get(&current).into_iter().flatten() {
                if seen.insert(child.clone()) {
                    result.push(child.clone());
                    to_visit.push(child.clone());
                }
            }
        }

        result
    }

    /// Generates RDF triples for the hierarchy
    pub fn to_triples(&self) -> Vec<Triple> {
        let mut triples = Vec::new();

        let mut containment: Vec<_> = self.containment.iter().collect();
        containment.sort();
        for (parent, children) in containment {
            for child in children {
                triples.push(Triple {
                    subject: child.clone(),
                    predicate: "geo:sfWithin".to_string(),
                    object: RdfValue::Uri(parent.clone()),
                });
                triples.push(Triple {
                    subject: parent.clone(),
                    predicate: "geo:sfContains".to_string(),
                    object: RdfValue::Uri(child.clone()),
                });
            }
        }

        triples
    }
}

impl Default for ZoneHierarchy {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geosparql::Geometry;

    #[test]
    fn test_spatial_reasoner_creation() {
        let reasoner = SpatialReasoner::new("https://example.org/");
        assert_eq!(reasoner.zones.len(), 0);
        assert_eq!(reasoner.relationships.len(), 0);
    }

    #[test]
    fn test_add_zone() {
        let mut reasoner = SpatialReasoner::new("https://example.org/");
        let zone = LegalZone::new(
            "https://example.org/zone/1",
            "Test Zone",
            "zoning",
            Geometry::point(0.0, 0.0),
            "https://example.org/jurisdiction/1",
        );
        reasoner.add_zone(zone);
        assert_eq!(reasoner.zones.len(), 1);
    }

    #[test]
    fn test_applicable_at_point_query() {
        let query = RegulationApplicability::applicable_at_point(139.6917, 35.6895);
        assert!(query.contains("geof:sfContains"));
        assert!(query.contains("POINT (139.6917 35.6895)"));
        assert!(query.contains("legalis:regulatedBy"));
    }

    #[test]
    fn test_regulations_in_jurisdiction_query() {
        let query = RegulationApplicability::regulations_in_jurisdiction(
            "https://example.org/jurisdiction/tokyo",
        );
        assert!(query.contains("eli:jurisdiction"));
        assert!(query.contains("legalis:regulatedBy"));
    }

    #[test]
    fn test_zone_hierarchy() {
        let mut hierarchy = ZoneHierarchy::new();
        hierarchy.add_containment("parent", "child1");
        hierarchy.add_containment("parent", "child2");
        hierarchy.add_containment("child1", "grandchild");

        assert_eq!(hierarchy.children("parent").len(), 2);
        assert_eq!(hierarchy.descendants("parent").len(), 3);
    }

    #[test]
    fn test_hierarchy_triples() {
        let mut hierarchy = ZoneHierarchy::new();
        hierarchy.add_containment(
            "https://example.org/zone/parent",
            "https://example.org/zone/child",
        );

        let triples = hierarchy.to_triples();
        assert!(triples.iter().any(|t| t.predicate == "geo:sfWithin"));
        assert!(triples.iter().any(|t| t.predicate == "geo:sfContains"));
    }
}
