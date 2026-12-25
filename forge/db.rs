use geo::{Area, BooleanOps, Contains, Intersects, MultiPolygon, Point};
use osmpbfreader::Tags;
use rstar::{AABB, RTree};
use std::collections::HashMap;

use crate::error::AtlasError;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurfKind {
    /// کشور
    Nation,
    /// استان / state
    Region,
    /// شهرستان
    Canton,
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
        let turf = Self::from_place(tags).or_else(|| Self::from_admin(tags));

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
            Self::City | Self::Town | Self::Village => TurfGroup::Settlement,
            Self::District => TurfGroup::District,
            Self::Mahale => TurfGroup::Mahale,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TurfGroup {
    Nation,
    Region,
    Canton,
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
            Self::Settlement => Self::Canton,
            Self::District => Self::Settlement,
            Self::Mahale => Self::District,
        })
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Turf {
    pub name: String,
    pub slug: String,
    pub poly: MultiPolygon<f64>,
    pub parent: u32,
    pub id: u32,
    pub osmid: i64,
    pub bbox: AABB<[f64; 2]>,
    pub center: Option<Point>,
    pub inside: Point,
    pub kind: TurfKind,
}

fn overlap(a: &geo::MultiPolygon<f64>, b: &geo::MultiPolygon<f64>) -> f64 {
    if !a.intersects(b) {
        return 0.0;
    }
    let inter = a.intersection(b).unsigned_area();
    let union = a.unsigned_area() + b.unsigned_area() - inter;
    if union > 0.0 { inter / union } else { 0.0 }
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
            osmid: 0,
        }
    }

    pub fn point(&self) -> geo::Point<f64> {
        self.center.unwrap_or(self.inside)
    }

    fn is_duplicate(&self, other: &Self) -> bool {
        overlap(&self.poly, &other.poly) >= 0.4
        // match (self.shape(), other.shape()) {
        //     (Shape::Point(p), Shape::Point(q)) => {
        //         Haversine.distance(*p, *q) < self.kind.radius_m()
        //     }
        //     // intersects also counts a point on the border, contains would not
        //     (Shape::Point(p), Shape::Area(area))
        //     | (Shape::Area(area), Shape::Point(p)) => area.intersects(p),
        //     (Shape::Area(x), Shape::Area(y)) => overlap(x, y) >= 0.4,
        // }
    }
}

impl rstar::RTreeObject for Turf {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        self.bbox
    }
}

#[derive(Default)]
pub struct SectorDb {
    pub turfs: Vec<Turf>,
    pub osmid_map: HashMap<i64, u32>,
    pub tree_map: HashMap<TurfGroup, rstar::RTree<Turf>>,
}

impl SectorDb {
    pub fn add_or_update(&mut self, mut turf: Turf) -> bool {
        let idx = self
            .osmid_map
            .get(&turf.osmid)
            .copied()
            .or_else(|| self.find_dup(&turf));

        if let Some(idx) = idx {
            let old_turf = &mut self.turfs[idx as usize];
            turf.id = old_turf.id;
            turf.parent = old_turf.parent;
            old_turf.clone_from(&turf);
            return false;
        }

        turf.id = self.turfs.len() as u32;
        self.osmid_map.insert(turf.osmid, turf.id);
        self.tree_map
            .entry(turf.kind.group())
            .or_default()
            .insert(turf.clone());
        self.turfs.push(turf);
        true
    }

    fn find_dup(&self, turf: &Turf) -> Option<u32> {
        let group = self.tree_map.get(&turf.kind.group())?;

        for f in group.locate_in_envelope_intersecting(turf.bbox) {
            if f.name != turf.name {
                continue;
            }
            if turf.is_duplicate(f) {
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

        let osmm = HashMap::from_iter(turfs.iter().map(|t| (t.osmid, t.id)));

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

        Ok(Self { turfs, osmid_map: osmm, tree_map })
    }

    pub fn re_parent(&mut self) {
        for t in self.turfs.iter_mut() {
            t.parent = 0;
            let mut target = t.kind.group().parent();
            loop {
                let Some(pkind) = target else { break };

                target = pkind.parent();
                let Some(map) = self.tree_map.get(&pkind) else { continue };

                let point = t.point();
                let aabb = rstar::AABB::from_point([point.x(), point.y()]);
                let mut pps = Vec::with_capacity(10);
                for p in map.locate_in_envelope_intersecting(aabb) {
                    if p.poly.contains(&point) {
                        pps.push((p, overlap(&t.poly, &p.poly)));
                    }
                    continue;
                }
                if pps.is_empty() {
                    continue;
                }

                pps.sort_by(|(_, a), (_, b)| a.total_cmp(b));
                t.parent = pps[0].0.id;
                break;
            }
        }

        for x in self.turfs.iter() {
            if x.parent != 0 {
                continue;
            }

            let p = x.point();
            println!(
                "no parent for {:?} {} | {},{}",
                x.kind,
                x.name,
                p.y(),
                p.x()
            );
        }
    }

    pub fn save(&self, name: &str) -> std::io::Result<()> {
        let jj = serde_json::to_vec(&self.turfs)?;
        std::fs::write(format!("{name}.json"), jj)?;

        let labels: Vec<TurfLabel> =
            self.turfs.iter().map(Into::into).collect();

        let jj = serde_json::to_vec(&labels)?;
        std::fs::write(format!("{name}-labels.json"), jj)?;

        Ok(())
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct TurfLabel {
    pub name: String,
    pub slug: String,
    pub parent: u32,
    pub kind: TurfKind,
}

impl From<&Turf> for TurfLabel {
    fn from(value: &Turf) -> Self {
        Self {
            name: value.name.clone(),
            slug: value.slug.clone(),
            kind: value.kind,
            parent: value.parent,
        }
    }
}
