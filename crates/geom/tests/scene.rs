//! Build a scene, save it, and read it back in each format.

use oxusd_geom::Geometry;
use oxusd_sdf::{LayerStore, Path, Value};
use oxusd_stage::{Stage, StageOptions, Time};
use std::sync::Arc;

/// Pixar's build writes this text for the same edits.
const EXPECTED: &str = r#"#usda 1.0
(
    defaultPrim = "World"
    endTimeCode = 10
    startTimeCode = 0
    upAxis = "Z"
)

def Xform "World"
{
    def Sphere "Ball"
    {
        double radius = 2
        double radius.timeSamples = {
            0: 1,
            10: 3,
        }
        double3 xformOp:translate = (1, 2, 3)
        uniform token[] xformOpOrder = ["xformOp:translate"]
    }

    def Mesh "Card"
    {
        int[] faceVertexCounts = [4]
        int[] faceVertexIndices = [0, 1, 2, 3]
        point3f[] points = [(0, 0, 0), (1, 0, 0), (1, 1, 0), (0, 1, 0)]
        token visibility = "invisible"
    }

    def "Copy" (
        prepend references = </World/Ball>
    )
    {
        double3 xformOp:translate = (-5, 0, 0)
    }
}

"#;

fn scene() -> Stage {
    let mut stage = Stage::in_memory();
    let done = stage.edit(|e| {
        e.set_metadata("upAxis", oxusd_sdf::Token::new("Z"));
        e.set_metadata("defaultPrim", oxusd_sdf::Token::new("World"));
        e.set_metadata("startTimeCode", 0.0);
        e.set_metadata("endTimeCode", 10.0);
        e.define("/World", "Xform")?;
        e.define("/World/Ball", "Sphere")?;
        e.set("/World/Ball.radius", 2.0)?;
        e.set_at("/World/Ball.radius", 10.0, 3.0)?;
        e.set_at("/World/Ball.radius", 0.0, 1.0)?;
        e.create("/World/Ball.xformOp:translate", "double3")?;
        e.set("/World/Ball.xformOp:translate", [1.0, 2.0, 3.0])?;
        e.set("/World/Ball.xformOpOrder", vec![String::from("xformOp:translate")])?;
        e.define("/World/Card", "Mesh")?;
        e.set("/World/Card.points", vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]])?;
        e.set("/World/Card.faceVertexCounts", vec![4])?;
        e.set("/World/Card.faceVertexIndices", vec![0, 1, 2, 3])?;
        e.set("/World/Card.visibility", "invisible")?;
        e.define("/World/Copy", "")?;
        e.reference("/World/Copy", "", "/World/Ball")?;
        e.create("/World/Copy.xformOp:translate", "double3")?;
        e.set("/World/Copy.xformOp:translate", [-5.0, 0.0, 0.0])
    });
    done.unwrap();
    stage
}

fn examine(stage: &Stage) {
    assert_eq!(stage.composition_errors(), Vec::<String>::new());
    let prim = |p: &str| stage.prim(&Path::new(p)).unwrap();
    let copy = prim("/World/Copy");
    assert_eq!(copy.type_name().as_str(), "Sphere");
    assert_eq!(copy.get("radius", 5.0).unwrap().as_f64(), Some(2.0));
    assert_eq!(copy.get("purpose", Time::Default).as_ref().and_then(Value::as_str), Some("default"));

    let g = Geometry::at(5.0);
    assert!(!g.is_visible(&prim("/World/Card")));
    let b = g.world_bound(&stage.root_prim(), &["default"]).aligned_range();
    assert_eq!((b.min, b.max), ([-7.0, -2.0, -2.0], [3.0, 4.0, 5.0]));
    let b = Geometry::at(10.0).world_bound(&copy, &["default"]).aligned_range();
    assert_eq!((b.min, b.max), ([-8.0, -3.0, -3.0], [-2.0, 3.0, 3.0]));

    let mesh = oxusd_geom::Mesh::read(&prim("/World/Card"), Time::Default).unwrap();
    mesh.validate().unwrap();
    assert_eq!(mesh.triangles(), [[0, 1, 2], [0, 2, 3]]);
    assert_eq!(oxusd_geom::up_axis(stage), "Z");
}

#[test]
fn author_and_query() {
    let stage = scene();
    assert_eq!(oxusd_sdf::write_usda(&stage.root_layer().data()), EXPECTED);
    examine(&stage);
}

#[test]
fn every_format_reads_back() {
    let dir = std::env::temp_dir().join(format!("oxusd-scene-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = scene().root_layer().data();
    for name in ["scene.usda", "scene.usdc", "scene.usd"] {
        let f = dir.join(name).display().to_string();
        oxusd_sdf::save_layer(&data, &f).unwrap();
        examine(&Stage::open(&f).unwrap());
    }
    let packed = oxusd_sdf::write_zip(&[("scene.usdc".into(), oxusd_sdf::write_usdc(&data))]).unwrap();
    let f = dir.join("scene.usdz").display().to_string();
    std::fs::write(&f, packed).unwrap();
    examine(&Stage::open(&f).unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn flattening_keeps_every_answer() {
    let flat = scene().flatten();
    assert!(!oxusd_sdf::write_usda(&flat.data()).contains("references"));
    examine(&Stage::from_layer(Arc::new(LayerStore::default()), flat, StageOptions::default()));
}

#[test]
fn failed_edits_change_nothing() {
    let mut stage = scene();
    let before = stage.root_layer().data();
    let r = stage.edit(|e| {
        e.define("/Other", "Cube")?;
        e.set("/Other.size", "large")
    });
    assert!(r.unwrap_err().contains("is not a double"));
    assert!(stage.edit(|e| e.set("/World/Ball.nonsense", 1.0)).is_err());
    assert!(stage.prim(&Path::new("/Other")).is_none());
    assert_eq!(*stage.root_layer().data(), *before);
}
