use geo::{Area, HasDimensions};
use osmpbfreader::{OsmId, OsmObj, OsmPbfReader};
use rstar::RTree;
use std::collections::{HashMap, HashSet};
use std::fs::File;

use crate::db::{SectorDb, Turf, TurfKind};
use crate::error::AtlasError;
use crate::utils::{get_safe_interior_point, rel_admin_centre};

mod db;
mod error;
mod utils;

const DB_PATH: &str = "sector-db";

fn main() -> Result<(), AtlasError> {
    let filename = std::env::args().nth(1).expect("no filename");
    println!("loading: {filename}");

    let en_locale = serde_json::from_str::<HashMap<String, String>>(
        &std::fs::read_to_string("data/en.json")?,
    )?;

    let mut sdb = SectorDb::load(DB_PATH)?;
    if sdb.turfs.is_empty() {
        sdb.turfs.push(Turf::empty());
    }

    // let filename = "data/armenia-latest.osm.pbf";
    let file = File::open(&filename).expect("Failed to open PBF");
    let mut pbf = OsmPbfReader::new(file);

    let objs = pbf.get_objs_and_deps(|obj| {
        if TurfKind::from_tags(&obj.tags()).is_ok() {
            return true;
        }

        obj.tags()
            .get("landuse")
            .map(|e| e.as_str() == "residential")
            .unwrap_or(false)
    })?;

    let mut residentials = Vec::with_capacity(15_000_000);
    let mut seen_ids = HashSet::with_capacity(objs.len());

    for obj in objs.values() {
        let tags = obj.tags();
        let Some(landuse) = tags.get("landuse") else { continue };
        if landuse.as_str() != "residential" {
            continue;
        }

        let poly = match obj {
            OsmObj::Way(way) => {
                seen_ids.extend(way.nodes.iter().map(|nid| OsmId::Node(*nid)));
                utils::way_build_geo_polygons(way, &objs)
            }
            OsmObj::Relation(rel) => {
                seen_ids.extend(rel.refs.iter().map(|r| r.member));
                utils::rel_build_geo_polygons(rel, &objs)
            }
            _ => continue,
        };

        seen_ids.insert(obj.id());
        if poly.is_empty() {
            continue;
        }

        let Some(inside) = get_safe_interior_point(&poly[0]) else {
            continue;
        };

        let turf = Turf {
            parent: 0,
            id: 0,

            name: String::new(),
            slug: String::new(),
            osmids: HashSet::from([obj.id().inner_id()]),
            bbox: utils::mpbb(&poly),
            inside,
            area: poly.unsigned_area(),
            poly,
            center: None,
            kind: TurfKind::Village,
        };
        residentials.push(turf);
    }

    // let mut place_centers = HashMap::with_capacity(10_000);
    // fn cbbox(p: geo::Point<f64>, kind: TurfKind) -> rstar::AABB<[f64; 2]> {
    //     const EARTH_RADIUS_M: f64 = 6371008.8;
    //
    //     let (lon, lat) = (p.x(), p.y());
    //     let angular = kind.radius_m() / EARTH_RADIUS_M;
    //
    //     let dlat = angular.to_degrees();
    //
    //     // Longitude degrees shrink toward the poles
    //     let ratio = angular.sin() / lat.to_radians().cos();
    //     let dlon = if ratio < 1.0 { ratio.asin().to_degrees() } else { 180.0 };
    //
    //     rstar::AABB::from_corners(
    //         [lon - dlon, (lat - dlat).max(-90.0)],
    //         [lon + dlon, (lat + dlat).min(90.0)],
    //     )
    // }

    let mut no_en_locale = HashSet::with_capacity(10_000);
    let mut added = 0u64;

    let total = objs.len();
    for (i, obj) in objs.values().enumerate() {
        let OsmObj::Relation(rel) = obj else { continue };
        if seen_ids.contains(&obj.id()) {
            continue;
        }

        let tags = obj.tags();
        let Ok(kind) = TurfKind::from_tags(tags) else { continue };

        let Some(name) = tags.get("name") else { continue };
        let name = utils::clean_name(tools::text_normalize(name.as_str()));

        let name_en = if let Some(ne) = tags.get("name:en") {
            ne.to_string()
        } else {
            match utils::build_en_name(&name, &en_locale) {
                Err(v) => {
                    no_en_locale.extend(v);
                    continue;
                }
                Ok(v) => v,
            }
        };

        let slug = utils::name_en_to_id(&name_en);
        let center = rel_admin_centre(rel, &objs);

        let poly = utils::rel_build_geo_polygons(rel, &objs);
        if poly.is_empty() {
            println!(
                "\x1b[33mwarning\x1b[m no geo for {} {kind:?} {name} | {slug}",
                rel.id.0
            );
            continue;
        }

        seen_ids.extend(rel.refs.iter().map(|r| r.member));
        seen_ids.insert(obj.id());

        let Some(inside) = get_safe_interior_point(&poly[0]) else {
            println!(
                "\x1b[33mwarning\x1b[m no inside point for {kind:?} {name} | {slug}"
            );
            continue;
        };

        let turf = Turf {
            parent: 0,
            id: 0,

            name,
            slug,
            osmids: HashSet::from([obj.id().inner_id()]),
            bbox: utils::mpbb(&poly),
            inside,
            area: poly.unsigned_area(),
            poly,
            center,
            kind,
        };
        if sdb.add_or_update(turf) {
            added += 1;
        }

        if i % 1000 == 0 {
            println!("{i}/{total} | added: {added}");
        }
    }

    residentials.retain(|t| {
        !sdb.tree_all
            .locate_in_envelope_intersecting(t.bbox)
            .any(|f| t.overlap(f, 0.4))
    });

    let residentials = RTree::bulk_load(residentials);

    for (i, obj) in objs.values().enumerate() {
        if seen_ids.contains(&obj.id()) {
            continue;
        }
        let OsmObj::Node(node) = obj else { continue };

        let tags = obj.tags();
        let Ok(kind) = TurfKind::from_tags(tags) else { continue };

        let Some(name) = tags.get("name") else { continue };
        let name = utils::clean_name(tools::text_normalize(name.as_str()));

        let name_en = if let Some(ne) = tags.get("name:en") {
            ne.to_string()
        } else {
            match utils::build_en_name(&name, &en_locale) {
                Err(v) => {
                    no_en_locale.extend(v);
                    continue;
                }
                Ok(v) => v,
            }
        };

        let slug = utils::name_en_to_id(&name_en);

        let x = node.decimicro_lon as f64 / 1e7;
        let y = node.decimicro_lat as f64 / 1e7;

        let center = geo::Point::new(x, y);

        seen_ids.insert(obj.id());

        // if sdb
        //     .tree_map
        //     .get(&TurfGroup::Settlement)
        //     .and_then(|tree| tree.locate_at_point([x, y]))
        //     .is_some()
        // {
        //     continue;
        // }

        let Some(rturf) = residentials.locate_at_point([x, y]) else {
            continue;
        };

        let mut turf = Turf {
            parent: 0,
            id: 0,

            name,
            slug,
            osmids: Default::default(),
            bbox: rturf.bbox,
            inside: rturf.inside,
            poly: rturf.poly.clone(),
            area: rturf.area,
            center: Some(center),
            kind,
        };
        turf.osmids.insert(obj.id().inner_id());
        turf.osmids.extend(&rturf.osmids);
        if sdb.add_or_update(turf) {
            added += 1;
        }

        if i % 1000 == 0 {
            println!("{i}/{total} | added: {added}");
        }
    }

    for w in no_en_locale {
        eprintln!(r#"  "{w}": "","#)
    }

    println!("added: {added}\nfinding dups");

    // sdb.find_dups();
    println!("re parenting");
    sdb.re_parent();
    println!("saving to {DB_PATH}");
    sdb.save(DB_PATH)?;

    Ok(())
}
