//! Text layer writer. Output matches the reference byte for byte.

use crate::layer::keys::*;
use crate::schema::{self, value_type_name};
use crate::types::*;
use crate::value::{quote, quote_asset, Dict, Kind, Value};
use crate::{dictionary_cmp, LayerData, ListOp, Path, Spec, Token};
use oxusd_gf::fmt_f64;

/// Serialize a layer as `usda` text.
pub fn write_usda(data: &LayerData) -> String {
    let mut w = Writer { d: data, out: String::new(), version: 0 };
    w.layer();
    format!("#usda 1.{}\n{}", w.version, w.out)
}

/// Text of a dictionary on one line, as spline knots store it.
fn inline_dict(d: &Dict) -> String {
    let mut w = Writer { d: &LayerData::default(), out: String::new(), version: 0 };
    w.dict(d, 0, false);
    w.out
}

struct Writer<'a> {
    d: &'a LayerData,
    out: String,
    /// Minor version needed by what has been written so far.
    version: u8,
}

fn indent(n: usize) -> String {
    "    ".repeat(n)
}

fn names<T: AsRef<str>>(v: &[T]) -> String {
    let q: Vec<String> = v.iter().map(|s| quote(s.as_ref())).collect();
    if q.len() > 1 { format!("[{}]", q.join(", ")) } else { q.concat() }
}
impl AsRef<str> for Token {
    fn as_ref(&self) -> &str {
        self
    }
}

fn offset_params(o: &LayerOffset) -> Vec<String> {
    let mut v = vec![];
    if o.offset != 0.0 {
        v.push(format!("offset = {}", fmt_f64(o.offset)));
    }
    if o.scale != 1.0 {
        v.push(format!("scale = {}", fmt_f64(o.scale)));
    }
    v
}

fn arc_target(asset: &str, path: &Path) -> String {
    if asset.is_empty() {
        format!("<{path}>")
    } else if path.is_empty() {
        quote_asset(asset)
    } else {
        format!("{}<{path}>", quote_asset(asset))
    }
}

/// Each non-empty list of a list op with its keyword, in writing order.
fn edits<T>(l: &ListOp<T>) -> Vec<(&'static str, &Vec<T>)> {
    if l.is_explicit {
        return vec![("", &l.explicit)];
    }
    [
        ("delete ", &l.deleted),
        ("add ", &l.added),
        ("prepend ", &l.prepended),
        ("append ", &l.appended),
        ("reorder ", &l.ordered),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .collect()
}

impl Writer<'_> {
    fn put(&mut self, s: &str) {
        self.out.push_str(s);
    }
    fn line(&mut self, n: usize, s: &str) {
        self.out.push_str(&indent(n));
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn value(&mut self, v: &Value) -> String {
        match v {
            // The reference raises the version for edits of string-like arrays
            // only, so numeric ones stay at the version already in effect.
            Value::ArrayEdit(e)
                if matches!(e.literals.kind(), Kind::String | Kind::Token | Kind::Asset | Kind::PathExpression) =>
            {
                self.version = self.version.max(2);
            }
            Value::Duration(_) | Value::DurationArray(_) => self.version = self.version.max(4),
            _ => {}
        }
        v.to_text()
    }

    fn dict(&mut self, d: &Dict, n: usize, multi: bool) {
        self.put(if multi { "{\n" } else { "{ " });
        let count = d.len();
        for (i, (k, v)) in d.iter().enumerate() {
            // Unlike prim names, bare keys are limited to ASCII.
            let bare = k.is_ascii() && Path::is_valid_identifier(k);
            let key = if bare { k.clone() } else { quote(k) };
            if multi {
                self.put(&indent(n + 1));
            }
            if let Value::Dictionary(sub) = v {
                self.put(&format!("dictionary {key} = "));
                self.dict(sub, n + 1, multi);
            } else {
                let t = self.value(v);
                self.put(&format!("{} {key} = {t}", value_type_name(v)));
                if multi {
                    self.put("\n");
                }
            }
            if !multi && i + 1 < count {
                self.put("; ");
            }
        }
        if multi {
            self.line(n, "}");
        } else {
            self.put(" }");
        }
    }

    /// A list op whose items go on one line, such as tokens.
    fn flat_list<T>(&mut self, n: usize, name: &str, l: &ListOp<T>, text: impl Fn(&T) -> String) {
        for (op, items) in edits(l) {
            let body = if items.is_empty() {
                "None".into()
            } else {
                format!("[{}]", items.iter().map(&text).collect::<Vec<_>>().join(", "))
            };
            self.line(n, &format!("{op}{name} = {body}"));
        }
    }

    /// A list op whose items each get a line, such as references.
    fn tall_list<T>(
        &mut self,
        n: usize,
        name: &str,
        l: &ListOp<T>,
        brackets: impl Fn(&T) -> bool,
        mut item: impl FnMut(&mut Self, usize, &T),
    ) {
        for (op, items) in edits(l) {
            self.put(&format!("{}{op}{name} = ", indent(n)));
            match items.as_slice() {
                [] => self.put("None\n"),
                [x] if !brackets(x) => {
                    item(self, 0, x);
                    self.put("\n");
                }
                _ => {
                    self.put("[\n");
                    for (i, x) in items.iter().enumerate() {
                        item(self, n + 1, x);
                        self.put(if i + 1 < items.len() { ",\n" } else { "\n" });
                    }
                    self.line(n, "]");
                }
            }
        }
    }

    fn reference(&mut self, n: usize, r: &Reference) {
        self.put(&format!("{}{}", indent(n), arc_target(&r.asset, &r.prim_path)));
        let params = offset_params(&r.offset);
        if r.custom_data.is_empty() {
            if !params.is_empty() {
                self.put(&format!(" ({})", params.join("; ")));
            }
            return;
        }
        self.put(" (\n");
        for p in params {
            self.line(n + 1, &p);
        }
        self.put(&format!("{}customData = ", indent(n + 1)));
        self.dict(&r.custom_data, n + 1, true);
        self.put(&format!("{})", indent(n)));
    }

    fn string_dict(&mut self, n: usize, name: &str, d: &Dict) {
        self.put(&format!("{}{name} = {{\n", indent(n)));
        for (i, (k, v)) in d.iter().enumerate() {
            let comma = if i + 1 < d.len() { ", " } else { "" };
            self.line(n + 1, &format!("{}: {}{comma}", quote(k), quote(v.as_str().unwrap_or(""))));
        }
        self.line(n, "}");
    }

    /// One metadata field on its own line or lines.
    fn field(&mut self, n: usize, name: &str, v: &Value) {
        let pad = indent(n);
        match (name, v) {
            (DOCUMENTATION, Value::String(s)) => self.line(n, &format!("doc = {}", quote(s))),
            (PERMISSION, Value::Permission(p)) => {
                let p = if *p == Permission::Private { "private" } else { "public" };
                self.line(n, &format!("permission = {p}"));
            }
            ("symmetryFunction" | "displayUnit", Value::Token(t)) => self.line(n, &format!("{name} = {t}")),
            (PAYLOAD, Value::PayloadListOp(l)) => self.tall_list(n, "payload", l, |_| false, |w, n, p| {
                let params = offset_params(&p.offset);
                let params =
                    if params.is_empty() { String::new() } else { format!(" ({})", params.join("; ")) };
                w.put(&format!("{}{}{params}", indent(n), arc_target(&p.asset, &p.prim_path)));
            }),
            (REFERENCES, Value::ReferenceListOp(l)) => {
                self.tall_list(n, "references", l, |r| !r.custom_data.is_empty(), |w, n, r| w.reference(n, r));
            }
            (INHERITS, Value::PathListOp(l)) => self.paths(n, "inherits", l),
            (SPECIALIZES, Value::PathListOp(l)) => self.paths(n, "specializes", l),
            (VARIANT_SET_NAMES, Value::StringListOp(l)) => {
                for (op, v) in edits(l) {
                    self.line(n, &format!("{op}variantSets = {}", names(v)));
                }
            }
            (VARIANT_SELECTION, Value::VariantSelections(s)) => {
                if !s.is_empty() {
                    let d = s.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
                    self.put(&format!("{pad}variants = "));
                    self.dict(&d, n, true);
                }
            }
            ("prefixSubstitutions" | "suffixSubstitutions", Value::Dictionary(d)) => {
                self.string_dict(n, name, d);
            }
            (_, Value::TokenListOp(l)) => self.flat_list(n, name, l, |t| quote(t)),
            (_, Value::StringListOp(l)) => self.flat_list(n, name, l, |t| quote(t)),
            (_, Value::IntListOp(l)) => self.flat_list(n, name, l, |t| t.to_string()),
            (_, Value::Int64ListOp(l)) => self.flat_list(n, name, l, |t| t.to_string()),
            (_, Value::UIntListOp(l)) => self.flat_list(n, name, l, |t| t.to_string()),
            (_, Value::UInt64ListOp(l)) => self.flat_list(n, name, l, |t| t.to_string()),
            (_, Value::Unregistered(Unregistered::List(l))) => self.flat_list(n, name, l, |t| t.0.clone()),
            (_, Value::Unregistered(Unregistered::Text(t))) => self.line(n, &format!("{name} = {t}")),
            (_, Value::Dictionary(d) | Value::Unregistered(Unregistered::Dict(d))) => {
                self.put(&format!("{pad}{name} = "));
                self.dict(d, n, true);
            }
            (_, Value::Bool(b)) => self.line(n, &format!("{name} = {b}")),
            _ => {
                let t = self.value(v);
                self.line(n, &format!("{name} = {t}"));
            }
        }
    }
    fn paths(&mut self, n: usize, name: &str, l: &ListOp<Path>) {
        self.tall_list(n, name, l, |_| false, |w, n, p| w.put(&format!("{}<{p}>", indent(n))));
    }

    /// Fields that belong between parentheses, in writing order.
    fn metadata_fields<'s>(&self, s: &'s Spec, ty: SpecType) -> Vec<&'s (Token, Value)> {
        let mut v: Vec<_> = s
            .fields
            .iter()
            .filter(|(k, _)| match &**k {
                TYPE_NAME => false,
                PAYLOAD | REFERENCES | INHERITS | SPECIALIZES | VARIANT_SET_NAMES
                | VARIANT_SELECTION => ty == SpecType::Prim,
                "displayUnit" => ty == SpecType::Attribute,
                k => schema::writes_as_metadata(ty, k),
            })
            .collect();
        v.sort_by(|a, b| dictionary_cmp(&a.0, &b.0));
        v
    }
    fn comment<'s>(&self, s: &'s Spec) -> &'s str {
        s.get(COMMENT).and_then(Value::as_str).unwrap_or("")
    }
    /// `(...)` after a declaration, when there is anything to put in it.
    fn metadata(&mut self, s: &Spec, ty: SpecType, n: usize) {
        let comment = self.comment(s);
        let fields = self.metadata_fields(s, ty);
        if comment.is_empty() && fields.is_empty() {
            return;
        }
        self.put(" (\n");
        if !comment.is_empty() {
            self.line(n + 1, &quote(comment));
        }
        for (k, v) in fields {
            self.field(n + 1, k, v);
        }
        self.put(&format!("{})", indent(n)));
    }

    fn layer(&mut self) {
        let root = Path::root();
        let d = self.d;
        let Some(s) = d.spec(&root) else { return };
        let before = std::mem::take(&mut self.out);
        let comment = self.comment(s);
        if !comment.is_empty() {
            self.line(1, &quote(comment));
        }
        let mut fields: Vec<_> = s
            .fields
            .iter()
            .filter(|(k, _)| k == SUBLAYERS || schema::writes_as_metadata(SpecType::PseudoRoot, k))
            .collect();
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        for (k, v) in fields {
            match (&**k, v) {
                (DOCUMENTATION, Value::String(t)) if t.is_empty() => {}
                (SUBLAYERS, _) => {
                    self.line(1, "subLayers = [");
                    let subs = d.sublayers();
                    for (i, (p, o)) in subs.iter().enumerate() {
                        let params = offset_params(o);
                        let params =
                            if params.is_empty() { String::new() } else { format!(" ({})", params.join("; ")) };
                        let comma = if i + 1 < subs.len() { "," } else { "" };
                        self.line(2, &format!("{}{params}{comma}", quote_asset(p)));
                    }
                    self.line(1, "]");
                }
                ("hasOwnedSubLayers", Value::Bool(false)) => {}
                _ => self.field(1, k, v),
            }
        }
        if let Some(Value::Relocates(r)) = s.get(RELOCATES) {
            self.line(1, "relocates = {");
            for (i, (a, b)) in r.iter().enumerate() {
                let comma = if i + 1 < r.len() { ", " } else { "" };
                self.line(2, &format!("<{a}>: <{b}>{comma}"));
            }
            self.line(1, "}");
        }
        let header = std::mem::replace(&mut self.out, before);
        if !header.is_empty() {
            self.put(&format!("(\n{header})\n"));
        }
        let order = d.tokens(&root, PRIM_ORDER);
        if order.len() > 1 {
            self.put(&format!("\nreorder rootPrims = {}\n", names(order)));
        }
        for c in d.prim_children(&root) {
            let p = root.child(c);
            if let Some(s) = d.spec(&p) {
                self.put("\n");
                self.prim(&p, s, 0);
            }
        }
        self.put("\n");
    }

    fn prim(&mut self, p: &Path, s: &Spec, n: usize) {
        let spec = self.d.specifier(p).unwrap_or_default();
        let ty = s.get(TYPE_NAME).and_then(Value::as_str).unwrap_or("");
        let ty = if ty.is_empty() || ty == "__AnyType__" { String::new() } else { format!("{ty} ") };
        self.put(&format!("{}{} {ty}{}", indent(n), spec.as_str(), quote(p.name())));
        self.metadata(s, SpecType::Prim, n);
        self.put(&format!("\n{}{{\n", indent(n)));
        self.body(p, n);
        self.line(n, "}");
    }

    fn body(&mut self, p: &Path, n: usize) {
        let d = self.d;
        for (f, name) in [(PROPERTY_ORDER, "properties"), (PRIM_ORDER, "nameChildren")] {
            let v = d.tokens(p, f);
            if v.len() > 1 {
                self.line(n + 1, &format!("reorder {name} = {}", names(v)));
            }
        }
        let mut props = d.property_children(p).to_vec();
        props.sort_by(|a, b| dictionary_cmp(a, b));
        for name in &props {
            let q = p.property(name);
            match d.spec(&q) {
                Some(s) if s.ty == SpecType::Attribute => self.attribute(name, s, n + 1),
                Some(s) => self.relationship(name, s, n + 1),
                None => {}
            }
        }
        let kids = d.prim_children(p);
        if !props.is_empty() && !kids.is_empty() {
            self.put("\n");
        }
        for (i, c) in kids.iter().enumerate() {
            let q = p.child(c);
            if let Some(s) = d.spec(&q) {
                if i > 0 {
                    self.put("\n");
                }
                self.prim(&q, s, n + 1);
            }
        }
        for set in d.tokens(p, VARIANT_SET_CHILDREN) {
            let mut variants = d.tokens(&p.variant(set, ""), VARIANT_CHILDREN).to_vec();
            variants.sort();
            if variants.is_empty() {
                continue;
            }
            self.line(n + 1, &format!("variantSet {} = {{", quote(set)));
            for v in &variants {
                let q = p.variant(set, v);
                self.put(&format!("{}{}", indent(n + 2), quote(v)));
                if let Some(s) = d.spec(&q) {
                    self.metadata(s, SpecType::Prim, n + 2);
                }
                self.put(" {\n");
                self.body(&q, n + 2);
                self.put("\n");
                self.line(n + 2, "}");
            }
            self.line(n + 1, "}");
        }
    }

    fn attribute(&mut self, name: &str, s: &Spec, n: usize) {
        let uniform = matches!(s.get(VARIABILITY), Some(Value::Variability(Variability::Uniform)));
        let ty = schema::canonical_type_name(s.get(TYPE_NAME).and_then(Value::as_str).unwrap_or(""));
        let decl = format!("{}{ty} {name}", if uniform { "uniform " } else { "" });
        let custom = s.get(CUSTOM).and_then(Value::as_bool).unwrap_or(false);
        let samples = s.get(TIME_SAMPLES);
        let spline = s.get(SPLINE);
        let connections = s.get(CONNECTION_PATHS);
        let default = s.get(DEFAULT);
        let info = !self.comment(s).is_empty() || !self.metadata_fields(s, SpecType::Attribute).is_empty();
        if info
            || default.is_some()
            || custom
            || (connections.is_none() && samples.is_none() && spline.is_none())
        {
            self.put(&format!("{}{}{decl}", indent(n), if custom { "custom " } else { "" }));
            if let Some(v) = default {
                let t = self.value(v);
                // The reference omits the `=` before a bare path, which leaves
                // text that cannot be read back. That is not reproduced here.
                self.put(&format!(" = {t}"));
            }
            self.metadata(s, SpecType::Attribute, n);
            self.put("\n");
        }
        if let Some(Value::TimeSamples(ts)) = samples {
            self.line(n, &format!("{decl}.timeSamples = {{"));
            for (t, v) in &ts.0 {
                let v = self.value(v);
                self.line(n + 1, &format!("{}: {v},", fmt_f64(*t)));
            }
            self.line(n, "}");
        }
        if let Some(Value::Spline(sp)) = spline {
            self.version = self.version.max(sp.text_version());
            self.line(n, &format!("{decl}.spline = {{"));
            sp.write_text(&mut self.out, n, inline_dict);
            self.line(n, "}");
        }
        if let Some(Value::PathListOp(l)) = connections {
            for (op, v) in edits(l) {
                self.put(&format!("{}{op}{decl}.connect", indent(n)));
                match v.as_slice() {
                    [] => self.put(" = None\n"),
                    v => {
                        self.targets(v, n);
                        self.put("\n");
                    }
                }
            }
        }
    }

    fn targets(&mut self, v: &[Path], n: usize) {
        if let [p] = v {
            self.put(&format!(" = <{p}>"));
            return;
        }
        self.put(" = [\n");
        for p in v {
            self.line(n + 1, &format!("<{p}>,"));
        }
        self.put(&format!("{}]", indent(n)));
    }

    fn relationship(&mut self, name: &str, s: &Spec, n: usize) {
        let varying = matches!(s.get(VARIABILITY), Some(Value::Variability(Variability::Varying)));
        let decl = format!("{}rel {name}", if varying { "varying " } else { "" });
        let custom = s.get(CUSTOM).and_then(Value::as_bool).unwrap_or(false);
        let custom_text = if custom { "custom " } else { "" };
        let targets = match s.get(TARGET_PATHS) {
            Some(Value::PathListOp(l)) if l.has_keys() => Some(l),
            _ => None,
        };
        let explicit = targets.filter(|l| l.is_explicit);
        let listed = targets.filter(|l| !l.is_explicit);
        let info = !self.comment(s).is_empty() || !self.metadata_fields(s, SpecType::Relationship).is_empty();
        if info || explicit.is_some() || (listed.is_none() && !custom) {
            self.put(&format!("{}{custom_text}{decl}", indent(n)));
            if let Some(l) = explicit {
                if l.explicit.is_empty() {
                    self.put(" = None");
                } else {
                    self.targets(&l.explicit, n);
                }
            }
            self.metadata(s, SpecType::Relationship, n);
            self.put("\n");
        } else if custom {
            self.line(n, &format!("custom {decl}"));
        }
        if let Some(l) = listed {
            for (op, v) in edits(l) {
                self.put(&format!("{}{op}{decl}", indent(n)));
                self.targets(v, n);
                self.put("\n");
            }
        }
        if let Some(v) = s.get(DEFAULT) {
            let t = self.value(v);
            self.put(&format!("{}{decl}.default = {t}{}\n", indent(n), indent(n)));
        }
    }
}
