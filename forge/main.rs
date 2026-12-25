use geo::algorithm::bounding_rect::BoundingRect;
use geo::{HasDimensions, MultiPolygon};
use osmpbfreader::{OsmObj, OsmPbfReader};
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

    let objs =
        pbf.get_objs_and_deps(|obj| TurfKind::from_tags(&obj.tags()).is_ok())?;

    // let mut place_centers = HashMap::with_capacity(10_000);

    fn mpbb(mp: &MultiPolygon<f64>) -> rstar::AABB<[f64; 2]> {
        let rect = mp.bounding_rect().unwrap();
        rstar::AABB::from_corners(
            [rect.min().x, rect.min().y],
            [rect.max().x, rect.max().y],
        )
    }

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

    // for obj in objs.values() {
    //     let tags = obj.tags();
    //     let Some(name) = tags.get("name") else { continue };
    //     let name = utils::clean_name(tools::text_normalize(name.as_str()));
    //
    //     let Ok(turf_kind) = TurfKind::from_tags(tags) else { continue };
    //
    //     let p = match obj {
    //         OsmObj::Node(node) => {
    //             let x = node.decimicro_lon as f64 / 1e7;
    //             let y = node.decimicro_lat as f64 / 1e7;
    //             geo::Point::new(x, y)
    //         }
    //         OsmObj::Relation(r) => {
    //             let Some(p) = rel_admin_centre(r, &objs) else { continue };
    //             p
    //         }
    //         _ => continue,
    //     };
    //
    //     place_centers.insert(name, p);
    // }

    let mut no_en_locale = HashSet::with_capacity(10_000);
    let mut seen_ids = HashSet::with_capacity(objs.len());
    let mut added = 0u64;

    for obj in objs.values() {
        let OsmObj::Relation(rel) = obj else { continue };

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

        let poly = utils::build_geo_polygons(rel, &objs);
        if poly.is_empty() {
            println!(
                "\x1b[33mwarning\x1b[m no geo for {kind:?} {name} | {slug}"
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
            osmid: obj.id().inner_id(),
            bbox: mpbb(&poly),
            inside,
            poly,
            center,
            kind,
        };
        if sdb.add_or_update(turf) {
            added += 1;
        }
    }

    // for obj in objs.values() {
    //     if seen_ids.contains(&obj.id()) {
    //         continue;
    //     }
    //
    //     let tags = obj.tags();
    //     let Some(name) = tags.get("name") else { continue };
    //     let name = utils::clean_name(tools::text_normalize(name.as_str()));
    //
    //     let name_en = match tags.get("name:en") {
    //         Some(ne) => ne.to_string(),
    //         None => match utils::build_en_name(&name, &en_locale) {
    //             Ok(v) => v,
    //             Err(missing) => {
    //                 no_en_locale.extend(missing);
    //                 continue;
    //             }
    //         },
    //     };
    //
    //     let slug = utils::name_en_to_id(&name_en);
    //
    //     let OsmObj::Node(node) = obj else { continue };
    //     seen_ids.insert(obj.id());
    //
    //     let Ok(kind) = TurfKind::from_tags(tags) else { continue };
    //     if kind.radius_m() < 1.0 {
    //         println!(
    //             "\x1b[33mwarning\x1b[m {kind:?} cant be a point {name} | {slug}"
    //         );
    //
    //         continue;
    //     }
    //
    //     let center = geo::Point::new(
    //         node.decimicro_lon as f64 / 1e7,
    //         node.decimicro_lat as f64 / 1e7,
    //     );
    //
    //     let turf = Turf {
    //         name,
    //         slug,
    //         id: 0,
    //         bbox: cbbox(center, kind),
    //         osmid: obj.id().inner_id(),
    //         poly: None,
    //         parent: 0,
    //         center: Some(center),
    //         inside: center,
    //         kind,
    //     };
    //     if sdb.add_or_update(turf) {
    //         added += 1;
    //     }
    // }

    for w in no_en_locale {
        eprintln!(r#"  "{w}": "","#)
    }

    println!("added: {added}");

    // std::fs::write("turf_map.json", &serde_json::to_vec_pretty(&turf_map)?)?;

    // if regions.is_empty() && nations.len() == 1 {
    //     let n = &nations[0];
    //     let r = db::Region {
    //         index: 0,
    //         canton_index: vec!["<empty>".to_string()],
    //         poly: n.poly.clone(),
    //         cantons: Default::default(),
    //         id: n.id.clone(),
    //         name: n.name.clone(),
    //         nation: n.id.clone(),
    //         bounding_box: mpbb(&n.poly),
    //         center: n.center,
    //     };
    //     regions.push(r);
    // }
    //
    // println!("Assembling hierarchy natively via Point-in-Polygon...");
    //
    // fn get_index(index: &mut Vec<String>, id: &str) -> usize {
    //     let mut empty_idx = 0;
    //     for (x, old_id) in index.iter().skip(1).enumerate() {
    //         if old_id.is_empty() && empty_idx == 0 {
    //             empty_idx = x;
    //             continue;
    //         }
    //
    //         if old_id == id {
    //             return x;
    //         }
    //     }
    //
    //     if empty_idx != 0 {
    //         index[empty_idx] = id.to_string();
    //         return empty_idx;
    //     }
    //
    //     if index.is_empty() {
    //         index.push("<empty>".to_string());
    //     }
    //
    //     let idx = index.len();
    //     index.push(id.to_string());
    //     idx
    // }
    //
    // fn poly_cmp(a: &MultiPolygon<f64>, b: &MultiPolygon<f64>) -> bool {
    //     a.unsigned_area() >= b.unsigned_area()
    // }
    //
    // for mut n in nations {
    //     assert!(!n.id.is_empty());
    //     if let Some(old) = sdb.nations.get_mut(&n.id) {
    //         if !poly_cmp(&n.poly, &old.poly) {
    //             println!("\x1b[33mnation\x1b[m {} already exists", n.name);
    //         } else {
    //             println!("\x1b[32mupdating nation\x1b[m {}", n.name);
    //             old.poly = n.poly;
    //             old.regions.clear();
    //         }
    //         continue;
    //     }
    //
    //     n.index = get_index(&mut sdb.index, &n.id);
    //     sdb.nations.insert(n.id.clone(), n);
    // }
    //
    // for mut r in regions {
    //     assert!(!r.id.is_empty());
    //     let Some(rc) = utils::get_safe_interior_point(&r.poly[0]) else {
    //         println!("\x1b[31mERR: {}", r.name);
    //         continue;
    //     };
    //
    //     let nation_id =
    //         nations_ids.iter().find(|&id| sdb.nations[id].poly.contains(&rc));
    //
    //     let Some(nation_id) = nation_id else {
    //         println!(
    //             "\x1b[93mWarning\x1b[m: Region '{}' center fell completely outside all Nations.",
    //             r.name
    //         );
    //         continue;
    //     };
    //
    //     let nation = sdb.nations.get_mut(nation_id).unwrap();
    //
    //     if let Some(old) = nation.regions.get_mut(&r.id) {
    //         if !poly_cmp(&r.poly, &old.poly) {
    //             println!("\x1b[33mregion\x1b[m {} already exists", r.name);
    //         } else {
    //             println!("\x1b[32mupdating region\x1b[m {}", r.name);
    //             old.poly = r.poly;
    //             old.cantons.clear();
    //         }
    //         continue;
    //     }
    //
    //     r.index = get_index(&mut nation.regions_index, &r.id);
    //     r.nation = nation.id.clone();
    //     nation.regions.insert(r.id.clone(), r);
    // }
    //
    // for mut c in cantons {
    //     assert!(!c.id.is_empty());
    //     let Some(cc) = utils::get_safe_interior_point(&c.poly[0]) else {
    //         println!("\x1b[31mERR: {}", c.name);
    //         continue;
    //     };
    //
    //     let nid =
    //         nations_ids.iter().find(|&id| sdb.nations[id].poly.contains(&cc));
    //
    //     let Some(nation_id) = nid else {
    //         println!(
    //             "\x1b[93mWarning\x1b[m: Canton '{}' center fell completely outside all Nations.",
    //             c.name
    //         );
    //         continue;
    //     };
    //
    //     let nation = sdb.nations.get_mut(nation_id).unwrap();
    //     let region = nation.regions.values_mut().find(|r| r.poly.contains(&cc));
    //
    //     let Some(region) = region else {
    //         println!(
    //             "\x1b[93mWarning\x1b[m: canton '{}' center fell completely outside all regions.",
    //             c.name
    //         );
    //         continue;
    //     };
    //
    //     if let Some(old) = region.cantons.get_mut(&c.id) {
    //         if !poly_cmp(&c.poly, &old.poly) {
    //             println!("\x1b[33mcanton\x1b[m {} already exists", c.name);
    //         } else {
    //             println!("\x1b[32mupdating canton\x1b[m {}", c.name);
    //             old.poly = c.poly;
    //         }
    //         continue;
    //     }
    //
    //     c.index = get_index(&mut region.canton_index, &c.id);
    //     c.nation = region.nation.clone();
    //     c.region = region.id.clone();
    //     region.cantons.insert(c.id.clone(), c);
    // }

    sdb.re_parent();
    sdb.save(DB_PATH)?;

    Ok(())
}
