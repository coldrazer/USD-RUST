//! Geometry on a stage: transforms, purpose, visibility, bounds, primvars and
//! mesh topology. Ports the basics of `pxr/usd/usdGeom`.

mod bounds;
mod mesh;
mod primvar;
mod xform;

pub use mesh::{triangulate, Mesh};
pub use primvar::{primvars, Primvar};

use bounds::Entry;
use oxusd_gf::Mat4d;
use oxusd_sdf::{Path, Value};
use oxusd_stage::{Prim, Stage, Time};
use std::cell::RefCell;
use std::collections::HashMap;

/// Answers questions about geometry at one time, remembering transforms and
/// bounds it has worked out.
pub struct Geometry {
    time: Time,
    world: RefCell<HashMap<Path, Mat4d>>,
    bounds: RefCell<HashMap<(Path, Option<String>), Entry>>,
    purposes: RefCell<HashMap<Path, Option<String>>>,
}

impl Geometry {
    pub fn at(time: impl Into<Time>) -> Self {
        Geometry { time: time.into(), world: RefCell::default(), bounds: RefCell::default(), purposes: RefCell::default() }
    }

    /// A prim's purpose: its own or else the nearest ancestor's authored one.
    pub fn purpose(&self, prim: &Prim) -> String {
        self.authored_purpose(prim).unwrap_or_else(|| {
            let own = if prim.is_a("Imageable") { prim.get("purpose", Time::Default) } else { None };
            own.as_ref().and_then(Value::as_str).unwrap_or("default").into()
        })
    }
    /// The purpose authored on a prim or its nearest ancestor with one.
    fn authored_purpose(&self, prim: &Prim) -> Option<String> {
        if let Some(p) = self.purposes.borrow().get(prim.path()) {
            return p.clone();
        }
        let a = prim.attribute("purpose").filter(|a| prim.is_a("Imageable") && a.has_authored_value());
        let own = a.and_then(|a| a.get(Time::Default)?.as_str().map(String::from));
        let p = own.or_else(|| self.authored_purpose(&prim.parent()?));
        self.purposes.borrow_mut().insert(prim.path().clone(), p.clone());
        p
    }

    /// Whether neither the prim nor any ancestor is invisible.
    pub fn is_visible(&self, prim: &Prim) -> bool {
        let mut p = Some(prim.clone());
        while let Some(x) = p {
            if self.is_hidden(&x) {
                return false;
            }
            p = x.parent();
        }
        true
    }
    fn is_hidden(&self, prim: &Prim) -> bool {
        prim.is_a("Imageable")
            && prim.get("visibility", self.time).as_ref().and_then(Value::as_str) == Some("invisible")
    }
}

/// Which way is up: `Y` unless the stage says otherwise.
pub fn up_axis(stage: &Stage) -> String {
    stage.metadata("upAxis").as_ref().and_then(Value::as_str).unwrap_or("Y").into()
}

/// The size of a scene unit: a centimetre unless the stage says otherwise.
pub fn meters_per_unit(stage: &Stage) -> f64 {
    stage.metadata("metersPerUnit").and_then(|v| v.as_f64()).unwrap_or(0.01)
}

/// Keeps the README's example working.
#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
struct Readme;
