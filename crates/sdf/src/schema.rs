//! What the format knows about fields: which are metadata on which specs and
//! what type each one has. Covers the core `Sdf` fields and those the standard
//! USD libraries register through `plugInfo.json`.

use crate::value::{Dict, Kind, Value};
use crate::{SpecType, Token};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FieldType {
    Scalar(Kind),
    Array(Kind),
    Dict,
    List(Kind),
    Permission,
    Payload,
    TypeName,
}
use FieldType::*;

const LAYER: u8 = 1;
const PRIM: u8 = 2;
const ATTR: u8 = 4;
const REL: u8 = 8;
const PROP: u8 = ATTR | REL;

/// `(field, where it is metadata, type)`
#[rustfmt::skip]
static METADATA: &[(&str, u8, FieldType)] = &[
    ("active", PRIM, Scalar(Kind::Bool)),
    ("allowedTokens", ATTR, Array(Kind::Token)),
    ("apiSchemas", PRIM, List(Kind::Token)),
    ("arraySizeConstraint", ATTR, Scalar(Kind::Int64)),
    ("assetInfo", PRIM | PROP, Dict),
    ("bindMaterialAs", REL, Scalar(Kind::Token)),
    ("clipSets", PRIM, List(Kind::String)),
    ("clips", PRIM, Dict),
    ("colorConfiguration", LAYER, Scalar(Kind::Asset)),
    ("colorManagementSystem", LAYER, Scalar(Kind::Token)),
    ("colorSpace", ATTR, Scalar(Kind::Token)),
    ("connectability", ATTR, Scalar(Kind::Token)),
    ("constraintTargetIdentifier", ATTR, Scalar(Kind::Token)),
    ("customData", PRIM | PROP, Dict),
    ("customLayerData", LAYER, Dict),
    ("defaultPrim", LAYER, Scalar(Kind::Token)),
    ("displayGroup", PROP, Scalar(Kind::String)),
    ("displayGroupOrder", PRIM, Array(Kind::String)),
    ("displayName", PRIM | PROP, Scalar(Kind::String)),
    ("documentation", LAYER | PRIM | PROP, Scalar(Kind::String)),
    ("elementSize", ATTR, Scalar(Kind::Int)),
    ("endFrame", LAYER, Scalar(Kind::Double)),
    ("endTimeCode", LAYER, Scalar(Kind::Double)),
    ("expressionVariables", LAYER, Dict),
    ("fallbackPrimTypes", LAYER, Dict),
    ("framePrecision", LAYER, Scalar(Kind::Int)),
    ("framesPerSecond", LAYER, Scalar(Kind::Double)),
    ("hasOwnedSubLayers", LAYER, Scalar(Kind::Bool)),
    ("hidden", PRIM | PROP, Scalar(Kind::Bool)),
    ("inactiveIds", PRIM, List(Kind::Int64)),
    ("instanceable", PRIM, Scalar(Kind::Bool)),
    ("interpolation", ATTR, Scalar(Kind::Token)),
    ("kilogramsPerUnit", LAYER, Scalar(Kind::Double)),
    ("kind", PRIM, Scalar(Kind::Token)),
    ("limits", ATTR, Dict),
    ("metersPerUnit", LAYER, Scalar(Kind::Double)),
    ("noLoadHint", REL, Scalar(Kind::Bool)),
    ("outputName", REL, Scalar(Kind::Token)),
    ("owner", LAYER, Scalar(Kind::String)),
    ("payload", PRIM, Payload),
    ("payloadAssetDependencies", PRIM, Array(Kind::Asset)),
    ("permission", PRIM | PROP, Permission),
    ("prefix", PRIM | PROP, Scalar(Kind::String)),
    ("prefixSubstitutions", PRIM, Dict),
    ("profiles", PRIM, Dict),
    ("renderSettingsPrimPath", LAYER, Scalar(Kind::String)),
    ("renderType", PROP, Scalar(Kind::Token)),
    ("sdrMetadata", PRIM | ATTR, Dict),
    ("sessionOwner", LAYER, Scalar(Kind::String)),
    ("startFrame", LAYER, Scalar(Kind::Double)),
    ("startTimeCode", LAYER, Scalar(Kind::Double)),
    ("suffix", PRIM | PROP, Scalar(Kind::String)),
    ("suffixSubstitutions", PRIM, Dict),
    ("symmetricPeer", PRIM | PROP, Scalar(Kind::String)),
    ("symmetryArguments", PRIM | PROP, Dict),
    ("symmetryFunction", PRIM | PROP, Scalar(Kind::Token)),
    ("timeCodesPerSecond", LAYER, Scalar(Kind::Double)),
    ("typeName", PRIM, TypeName),
    ("uiHints", PRIM | PROP, Dict),
    ("unauthoredValuesIndex", ATTR, Scalar(Kind::Int)),
    ("upAxis", LAYER, Scalar(Kind::Token)),
    ("weight", ATTR, Scalar(Kind::Float)),
];

/// Fields that are valid but not metadata, so they have their own syntax.
#[rustfmt::skip]
static STRUCTURAL: &[(&str, u8)] = &[
    ("comment", LAYER | PRIM | PROP),
    ("primChildren", LAYER | PRIM),
    ("layerRelocates", LAYER),
    ("primOrder", LAYER | PRIM),
    ("subLayers", LAYER),
    ("subLayerOffsets", LAYER),
    ("specifier", PRIM),
    ("inheritPaths", PRIM),
    ("specializes", PRIM),
    ("properties", PRIM),
    ("propertyOrder", PRIM),
    ("references", PRIM),
    ("variantSelection", PRIM),
    ("variantSetChildren", PRIM),
    ("variantSetNames", PRIM),
    ("custom", PROP),
    ("variability", PROP),
    ("default", PROP),
    ("typeName", ATTR),
    ("spline", ATTR),
    ("connectionChildren", ATTR),
    ("connectionPaths", ATTR),
    ("displayUnit", ATTR),
    ("timeSamples", ATTR),
    ("targetChildren", REL),
    ("targetPaths", REL),
];

fn mask(spec: SpecType) -> u8 {
    match spec {
        SpecType::PseudoRoot => LAYER,
        SpecType::Prim | SpecType::Variant => PRIM,
        SpecType::Attribute => ATTR,
        SpecType::Relationship => REL,
        _ => 0,
    }
}

/// The type of `field` if it is registered metadata for `spec`.
pub fn metadata_type(spec: SpecType, field: &str) -> Option<FieldType> {
    let m = mask(spec);
    let i = METADATA.binary_search_by(|(n, _, _)| n.cmp(&field)).ok()?;
    (METADATA[i].1 & m != 0).then_some(METADATA[i].2)
}

/// True for fields with dedicated syntax on this kind of spec.
pub fn is_structural(spec: SpecType, field: &str) -> bool {
    let m = mask(spec);
    STRUCTURAL.iter().any(|(n, s)| *n == field && s & m != 0)
}

/// True when the writer lists the field between parentheses: known metadata,
/// or anything unknown.
pub fn writes_as_metadata(spec: SpecType, field: &str) -> bool {
    metadata_type(spec, field).is_some() || !is_structural(spec, field)
}

/// Fallback for metadata that is not authored, where one is registered.
pub fn metadata_fallback(field: &str) -> Option<Value> {
    Some(match field {
        "active" => Value::Bool(true),
        "hidden" | "instanceable" | "hasOwnedSubLayers" | "noLoadHint" => Value::Bool(false),
        "timeCodesPerSecond" | "framesPerSecond" => Value::Double(24.0),
        "startTimeCode" | "endTimeCode" => Value::Double(0.0),
        "framePrecision" => Value::Int(3),
        "metersPerUnit" => Value::Double(0.01),
        "kilogramsPerUnit" => Value::Double(1.0),
        "upAxis" => Value::Token("Y".into()),
        "interpolation" => Value::Token("constant".into()),
        "elementSize" => Value::Int(1),
        "unauthoredValuesIndex" => Value::Int(-1),
        "connectability" => Value::Token("full".into()),
        "customData" | "assetInfo" | "customLayerData" | "clips" => Value::Dictionary(Dict::new()),
        "documentation" | "comment" | "displayName" | "displayGroup" => Value::String(String::new()),
        "kind" | "colorSpace" => Value::Token("".into()),
        _ => return None,
    })
}

/// A resolved attribute type name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ValueType {
    pub kind: Kind,
    pub array: bool,
}

/// Names that share a storage type with a basic type, including the older
/// spellings that files may still contain.
#[rustfmt::skip]
static ALIASES: &[(&str, Kind)] = &[
    ("point3h", Kind::Vec3h), ("point3f", Kind::Vec3f), ("point3d", Kind::Vec3d),
    ("vector3h", Kind::Vec3h), ("vector3f", Kind::Vec3f), ("vector3d", Kind::Vec3d),
    ("normal3h", Kind::Vec3h), ("normal3f", Kind::Vec3f), ("normal3d", Kind::Vec3d),
    ("color3h", Kind::Vec3h), ("color3f", Kind::Vec3f), ("color3d", Kind::Vec3d),
    ("color4h", Kind::Vec4h), ("color4f", Kind::Vec4f), ("color4d", Kind::Vec4d),
    ("texCoord2h", Kind::Vec2h), ("texCoord2f", Kind::Vec2f), ("texCoord2d", Kind::Vec2d),
    ("texCoord3h", Kind::Vec3h), ("texCoord3f", Kind::Vec3f), ("texCoord3d", Kind::Vec3d),
    ("frame4d", Kind::Matrix4d), ("opaque", Kind::Opaque), ("group", Kind::Opaque),
    ("Vec2i", Kind::Vec2i), ("Vec2h", Kind::Vec2h), ("Vec2f", Kind::Vec2f), ("Vec2d", Kind::Vec2d),
    ("Vec3i", Kind::Vec3i), ("Vec3h", Kind::Vec3h), ("Vec3f", Kind::Vec3f), ("Vec3d", Kind::Vec3d),
    ("Vec4i", Kind::Vec4i), ("Vec4h", Kind::Vec4h), ("Vec4f", Kind::Vec4f), ("Vec4d", Kind::Vec4d),
    ("Point", Kind::Vec3d), ("PointFloat", Kind::Vec3f),
    ("Normal", Kind::Vec3d), ("NormalFloat", Kind::Vec3f),
    ("Vector", Kind::Vec3d), ("VectorFloat", Kind::Vec3f),
    ("Color", Kind::Vec3d), ("ColorFloat", Kind::Vec3f),
    ("Quath", Kind::Quath), ("Quatf", Kind::Quatf), ("Quatd", Kind::Quatd),
    ("Matrix2d", Kind::Matrix2d), ("Matrix3d", Kind::Matrix3d), ("Matrix4d", Kind::Matrix4d),
    ("Frame", Kind::Matrix4d), ("Transform", Kind::Matrix4d),
    ("PointIndex", Kind::Int), ("EdgeIndex", Kind::Int), ("FaceIndex", Kind::Int),
    ("Schema", Kind::Token),
];

/// Current spelling of a type name; the retired `Vec3f` becomes `float3`.
pub fn canonical_type_name(name: &str) -> std::borrow::Cow<'_, str> {
    let (base, tail) = name.strip_suffix("[]").map_or((name, ""), |b| (b, "[]"));
    let new = match base {
        "Point" => "point3d",
        "PointFloat" => "point3f",
        "Normal" => "normal3d",
        "NormalFloat" => "normal3f",
        "Vector" => "vector3d",
        "VectorFloat" => "vector3f",
        "Color" => "color3d",
        "ColorFloat" => "color3f",
        "Frame" => "frame4d",
        _ if base.starts_with(['V', 'Q', 'M']) => match find_type(base) {
            Some(t) => t.kind.type_name(),
            None => return name.into(),
        },
        _ => return name.into(),
    };
    format!("{new}{tail}").into()
}

/// Look up a type name such as `point3f[]`.
pub fn find_type(name: &str) -> Option<ValueType> {
    let (base, array) = match name.strip_suffix("[]") {
        Some(b) => (b, true),
        None => (name, false),
    };
    macro_rules! base {
        ($(($v:ident, $a:ident, $t:ty, $id:literal, $n:literal, [$($d:literal),*])),* $(,)?) => {
            match base {
                $($n => Some(Kind::$v),)*
                _ => ALIASES.iter().find(|(n, _)| *n == base).map(|(_, k)| *k),
            }
        };
    }
    let kind = crate::with_elem_types!(base)?;
    if array && kind == Kind::Opaque {
        return None;
    }
    Some(ValueType { kind, array })
}

/// Type name used for a value inside a dictionary.
pub fn value_type_name(v: &Value) -> Token {
    let n = v.kind().type_name();
    if v.is_array() { format!("{n}[]").into() } else { n.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        assert!(METADATA.windows(2).all(|w| w[0].0 < w[1].0), "METADATA must stay sorted");
        assert_eq!(metadata_type(SpecType::Prim, "kind"), Some(Scalar(Kind::Token)));
        assert_eq!(metadata_type(SpecType::Attribute, "kind"), None);
        assert!(!writes_as_metadata(SpecType::Prim, "references"));
        assert!(writes_as_metadata(SpecType::Prim, "somethingCustom"));
        assert_eq!(find_type("point3f[]"), Some(ValueType { kind: Kind::Vec3f, array: true }));
        assert_eq!(find_type("nope"), None);
    }
}
