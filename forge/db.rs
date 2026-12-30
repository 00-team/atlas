use geo::{
    Area, BooleanOps, Contains, Distance, Euclidean, Haversine, MultiPolygon,
    Point,
};
use osmpbfreader::Tags;
use rstar::{AABB, Envelope, RTree};
use std::collections::HashMap;
use std::{cmp::Ordering, collections::HashSet};

use crate::{error::AtlasError, utils::mpbb};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[derive(PartialOrd, Ord)]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurfKind {
    /// کشور
    Nation,
    /// استان / state
    Region,
    /// شهرستان
    Canton,
    /// جزیره
    Island,
    /// کلان شهر. شهر بزرگ
    City,
    /// شهر
    Town,
    /// روستا / village
    Village,
    /// منطقه
    District,
    /// محله / neighbourhood
    Mahale,
}

impl TurfKind {
    pub fn from_tags(tags: &Tags) -> Result<Self, AtlasError> {
        let turf = Self::from_admin(tags).or_else(|| Self::from_place(tags));

        if let Some(turf) = turf {
            return Ok(turf);
        }

        Err(AtlasError::UnknownTurf)
    }

    pub fn from_admin(tags: &Tags) -> Option<Self> {
        let bd = tags.get("boundary")?;
        if bd != "administrative" {
            return None;
        }

        Some(match tags.get("admin_level")?.as_str() {
            "2" => Self::Nation,
            "4" => Self::Region,
            "5" => Self::Canton,
            _ => return None,
        })
    }

    pub fn from_place(tags: &Tags) -> Option<Self> {
        Some(match tags.get("place")?.as_str() {
            "island" => Self::Island,
            "city" => Self::City,
            "town" => Self::Town,
            "village" => Self::Village,
            "suburb" => Self::District,
            "neighbourhood" => Self::Mahale,
            _ => return None,
        })
    }

    pub const fn group(self) -> TurfGroup {
        match self {
            Self::Nation => TurfGroup::Nation,
            Self::Region => TurfGroup::Region,
            Self::Canton => TurfGroup::Canton,
            Self::Island => TurfGroup::Island,
            Self::City | Self::Town | Self::Village => TurfGroup::Settlement,
            Self::District => TurfGroup::District,
            Self::Mahale => TurfGroup::Mahale,
        }
    }

    pub const fn parsi(&self) -> &'static str {
        match self {
            Self::Nation => "کشور",
            Self::Region => "استان",
            Self::Canton => "شهرستان",
            Self::Island => "جزیره",
            Self::City => "شهر",
            Self::Town => "شهر",
            Self::Village => "روستای",
            Self::District => "منطقه",
            Self::Mahale => "محله",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TurfGroup {
    Nation,
    Region,
    Canton,
    Island,
    /// City, Town, Village
    Settlement,
    District,
    Mahale,
}

impl TurfGroup {
    pub const fn parent(&self) -> Option<Self> {
        Some(match self {
            Self::Nation => return None,
            Self::Region => Self::Nation,
            Self::Canton => Self::Region,
            Self::Island => Self::Canton,
            Self::Settlement => Self::Island,
            Self::District => Self::Settlement,
            Self::Mahale => Self::District,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Turf {
    pub name: String,
    pub slug: String,
    pub poly: MultiPolygon<f64>,
    pub parent: u32,
    pub id: u32,
    pub osmids: HashSet<i64>,
    pub bbox: AABB<[f64; 2]>,
    pub center: Option<Point>,
    pub inside: Point,
    pub kind: TurfKind,
    pub area: f64,
}

impl Turf {
    pub fn empty() -> Self {
        Self {
            name: "<empty>".to_string(),
            slug: "empty".to_string(),
            poly: geo::MultiPolygon::new(Default::default()),
            parent: 0,
            id: 0,
            inside: geo::Point::new(0.0, 0.0),
            center: None,
            bbox: rstar::AABB::from_corners([0.0, 0.0], [0.0, 0.0]),
            kind: TurfKind::Nation,
            osmids: Default::default(),
            area: 0.0,
        }
    }

    pub fn point(&self) -> geo::Point<f64> {
        self.center.unwrap_or(self.inside)
    }

    /// Cheap rejection. Never discards a real match.
    fn could_overlap(&self, other: &Self, threshold: f64) -> bool {
        // IoU <= smaller area / larger area
        if self.area.min(other.area) <= threshold * self.area.max(other.area) {
            return false;
        }

        // IoU > T requires intersection > T * (A + B) / (1 + T),
        // and the intersection can't be bigger than the bbox overlap
        let (a, b) = (self.bbox, other.bbox);
        let w = a.upper()[0].min(b.upper()[0]) - a.lower()[0].max(b.lower()[0]);
        let h = a.upper()[1].min(b.upper()[1]) - a.lower()[1].max(b.lower()[1]);

        w.max(0.0) * h.max(0.0)
            > threshold * (self.area + other.area) / (1.0 + threshold)
    }

    pub fn overlap(&self, other: &Self, threshold: f64) -> bool {
        if !self.could_overlap(other, threshold) {
            return false;
        }

        if self.area > 0.0 && self.poly == other.poly {
            return true;
        }

        let inter = self.poly.intersection(&other.poly).unsigned_area();
        inter > threshold * (self.area + other.area - inter)

        // if !self.poly.intersects(other.poly) {
        //     return 0.0;
        // }
        // let inter = a.intersection(b).unsigned_area();
        // let union = a.unsigned_area() + b.unsigned_area() - inter;
        // if union > 0.0 { inter / union } else { 0.0 }
    }

    // fn is_duplicate(&self, other: &Self) -> bool {
    //     overlap(&self.poly, &other.poly) >= 0.4
    //     // match (self.shape(), other.shape()) {
    //     //     (Shape::Point(p), Shape::Point(q)) => {
    //     //         Haversine.distance(*p, *q) < self.kind.radius_m()
    //     //     }
    //     //     // intersects also counts a point on the border, contains would not
    //     //     (Shape::Point(p), Shape::Area(area))
    //     //     | (Shape::Area(area), Shape::Point(p)) => area.intersects(p),
    //     //     (Shape::Area(x), Shape::Area(y)) => overlap(x, y) >= 0.4,
    //     // }
    // }
}

impl rstar::RTreeObject for Turf {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        self.bbox
    }
}

impl rstar::PointDistance for Turf {
    fn distance_2(&self, p: &[f64; 2]) -> f64 {
        if self.contains_point(p) {
            return 0.0;
        }
        let d = Euclidean.distance(&Point::new(p[0], p[1]), &self.poly);
        d * d
    }

    fn contains_point(&self, p: &[f64; 2]) -> bool {
        self.bbox.contains_point(p)
            && self.poly.contains(&Point::new(p[0], p[1]))
    }
}

#[derive(Default)]
pub struct SectorDb {
    pub turfs: Vec<Turf>,
    pub osmid_map: HashMap<i64, u32>,
    pub tree_map: HashMap<TurfGroup, rstar::RTree<Turf>>,
    pub tree_all: rstar::RTree<Turf>,
}

impl SectorDb {
    pub fn add_or_update(&mut self, mut turf: Turf) -> bool {
        let idx = turf
            .osmids
            .iter()
            .find_map(|id| self.osmid_map.get(id))
            .copied()
            .or_else(|| self.find_dup(&turf));

        let Some(idx) = idx else {
            turf.id = self.turfs.len() as u32;
            for oid in turf.osmids.iter() {
                self.osmid_map.insert(*oid, turf.id);
            }
            self.tree_map
                .entry(turf.kind.group())
                .or_default()
                .insert(turf.clone());
            self.tree_all.insert(turf.clone());
            self.turfs.push(turf);

            return true;
        };

        let old_turf = &mut self.turfs[idx as usize];
        for oid in turf.osmids.iter() {
            self.osmid_map.insert(*oid, old_turf.id);
        }
        old_turf.osmids.extend(turf.osmids);

        if turf.poly.unsigned_area() > old_turf.poly.unsigned_area() {
            old_turf.poly = turf.poly;
            old_turf.bbox = mpbb(&old_turf.poly);
        }
        if turf.center.is_some() && old_turf.center.is_none() {
            old_turf.center = turf.center;
        }

        let ordering = turf.kind.cmp(&old_turf.kind);

        if !old_turf.name.contains(&turf.name) {
            old_turf.name = match ordering {
                Ordering::Less => {
                    format!(
                        "{} ({} {})",
                        turf.name,
                        old_turf.kind.parsi(),
                        old_turf.name
                    )
                }
                Ordering::Greater => {
                    format!(
                        "{} ({} {})",
                        old_turf.name,
                        turf.kind.parsi(),
                        turf.name
                    )
                }
                Ordering::Equal => format!("{} و {}", old_turf.name, turf.name),
            };

            match ordering {
                Ordering::Less => {
                    old_turf.slug = turf.slug;
                }
                Ordering::Equal => {
                    old_turf.slug += "-";
                    old_turf.slug += &turf.slug;
                }
                _ => {}
            };
        }

        if ordering == Ordering::Less {
            old_turf.kind = turf.kind;
        }

        // if turf.kind < old_turf.kind {
        //     old_turf.kind = turf.kind;
        //
        //     if turf.name != old_turf.name {
        //         old_turf.name = format!(
        //             "{} ({:?} {})",
        //             turf.name, old_turf.kind, old_turf.name
        //         );
        //         old_turf.slug = turf.slug;
        //     }
        // } else if turf.kind > old_turf.kind {
        //     if turf.name != old_turf.name {
        //         old_turf.name += &format!(" ({:?} {})", turf.kind, turf.name);
        //     }
        // } else {
        //     if turf.name != old_turf.name {
        //         old_turf.name += &format!(" و {}", turf.name);
        //     }
        // }

        // old_turf.clone_from(&turf);
        false
    }

    fn find_dup(&self, turf: &Turf) -> Option<u32> {
        for f in self.tree_all.locate_in_envelope_intersecting(turf.bbox) {
            if turf.overlap(&f, 0.98) {
                println!(
                    "[\x1b[35mDUP\x1b[m] {:?} {} dup of {:?} {}",
                    turf.kind, turf.name, f.kind, f.name
                );
                return Some(f.id);
            }
        }

        None
    }

    pub fn load(name: &str) -> std::io::Result<Self> {
        let raw = match std::fs::read(format!("{name}.json")) {
            Ok(v) => v,
            Err(e) => match e.kind() {
                std::io::ErrorKind::NotFound => return Ok(Self::default()),
                _ => return Err(e)?,
            },
        };

        let mut turfs = serde_json::from_slice::<Vec<Turf>>(&raw)?;
        turfs.iter_mut().enumerate().for_each(|(i, t)| t.id = i as u32);

        let osmm = HashMap::from_iter(
            turfs.iter().flat_map(|t| t.osmids.iter().map(|oid| (*oid, t.id))),
        );

        let mut turf_map = HashMap::with_capacity(10);
        for t in turfs.iter() {
            turf_map
                .entry(t.kind.group())
                .or_insert(Vec::with_capacity(turfs.len()))
                .push(t.clone());
        }

        let tree_map = HashMap::from_iter(
            turf_map.into_iter().map(|(g, vt)| (g, RTree::bulk_load(vt))),
        );

        // let tree_map = HashMap::from_iter(turfs.iter().map(|t| (t.kind.group(), t)))

        Ok(Self {
            tree_all: RTree::bulk_load(turfs.clone()),
            turfs,
            osmid_map: osmm,
            tree_map,
        })
    }

    // pub fn find_dups(&self) {
    //     for t in self.turfs.iter() {
    //         for p in self.tree_all.locate_in_envelope_intersecting(t.bbox) {
    //             if t.id >= p.id {
    //                 continue;
    //             }
    //
    //             let o = overlap(&t.poly, &p.poly);
    //             if o > 0.9 {
    //                 println!(
    //                     "{:?} {:?} {} overlaps {:?} {:?} {} = {o}",
    //                     t.osmids, t.kind, t.name, p.osmids, p.kind, p.name,
    //                 );
    //             }
    //         }
    //     }
    // }

    pub fn re_parent(&mut self) {
        for t in self.turfs.iter_mut() {
            t.parent = 0;
            let mut target = t.kind.group().parent();
            loop {
                let Some(pkind) = target else { break };

                target = pkind.parent();
                let Some(map) = self.tree_map.get(&pkind) else { continue };

                let point = t.point();
                let mut pps = Vec::with_capacity(10);
                for p in map.locate_all_at_point([point.x(), point.y()]) {
                    // pps.push((p, overlap(&t.poly, &p.poly)));
                    pps.push((
                        TurfLabel::from(p),
                        Haversine.distance(point, p.point()),
                    ));
                }

                if t.name == "شمیرانات" {
                    println!(
                        "parent of {} {point:?}, {pkind:?}\n{pps:?}",
                        t.name
                    );
                }

                if pps.is_empty() {
                    continue;
                }

                pps.sort_by(|(_, a), (_, b)| a.total_cmp(b));
                // if pps.len() > 1 {
                //     println!(
                //         "\nmultiple parents for {:?} {}",
                //         t.osmids, t.name
                //     );
                //     for (x, d) in pps {
                //         println!("  {:?} {} | {d}", x.osmids, x.name);
                //     }
                //     continue;
                // }

                t.parent = pps[0].0.id;
                break;
            }
        }

        // NOTE: you cannot delete anything cus the id and parents gets fucked
        // self.turfs.retain(|t| {
        //     if t.parent != 0 || t.kind == TurfKind::Nation {
        //         return true;
        //     }
        //
        //     // let p = t.point();
        //     // println!(
        //     //     "no parent for {:?} {} | {},{}",
        //     //     t.kind,
        //     //     t.name,
        //     //     p.y(),
        //     //     p.x()
        //     // );
        //     false
        // });
    }

    pub fn save(&self, name: &str) -> std::io::Result<()> {
        let jj = serde_json::to_vec(&self.turfs)?;
        std::fs::write(format!("{name}.json"), jj)?;

        let labels: Vec<TurfLabel> =
            self.turfs.iter().map(Into::into).collect();

        let jj = serde_json::to_vec_pretty(&labels)?;
        std::fs::write(format!("{name}-labels.json"), jj)?;

        Ok(())
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TurfLabel {
    pub name: String,
    pub slug: String,
    pub id: u32,
    pub parent: u32,
    pub kind: TurfKind,
    pub osmids: HashSet<i64>,
}

impl From<&Turf> for TurfLabel {
    fn from(value: &Turf) -> Self {
        Self {
            id: value.id,
            name: value.name.clone(),
            slug: value.slug.clone(),
            kind: value.kind,
            parent: value.parent,
            osmids: value.osmids.clone(),
        }
    }
}
