//! `oxusd compose`: show how each prim is composed. The layout is that of
//! `testPcpCompositionResults` in the OpenUSD repository, whose expected
//! outputs serve as a check on this implementation.

use oxusd_pcp::{Cache, Payloads};
use oxusd_sdf::{Layer, LayerStore, Path, SpecType, Token};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Component, Path as FilePath, PathBuf};
use std::sync::Arc;

#[derive(Default)]
pub struct Options {
    pub file: String,
    pub session: Option<String>,
    /// Compose only payloads on prims with (or without) this in their path.
    pub payloads: Option<(bool, String)>,
    pub fallbacks: BTreeMap<String, Vec<String>>,
}

/// `path` relative to the directory `base`.
fn relative(path: &str, base: &FilePath) -> String {
    let path = path.split(":SDF_FORMAT_ARGS:").next().unwrap();
    let (a, b): (Vec<Component>, Vec<Component>) =
        (FilePath::new(path).components().collect(), base.components().collect());
    let n = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut p = PathBuf::new();
    b[n..].iter().for_each(|_| p.push(".."));
    a[n..].iter().for_each(|c| p.push(c));
    p.display().to_string()
}

fn list(v: &[Token]) -> String {
    let v: Vec<String> = v.iter().map(|t| format!("'{t}'")).collect();
    format!("[{}]", v.join(", "))
}

fn section(out: &mut String, title: &str, m: &BTreeMap<Path, Vec<Path>>) {
    if !m.is_empty() {
        let _ = writeln!(out, "\n{title}:");
        for (p, v) in m {
            let _ = writeln!(out, "{p}:");
            v.iter().for_each(|t| {
                let _ = writeln!(out, "    {t}");
            });
        }
    }
}

pub fn run(o: Options) -> Result<String, String> {
    let store = Arc::new(LayerStore::default());
    let open = |f: &str| -> Result<Arc<Layer>, String> {
        let p = std::path::absolute(f).map_err(|e| e.to_string())?;
        store.open(&p.display().to_string())
    };
    let root = open(&o.file)?;
    let session = o.session.as_deref().map(open).transpose()?;
    let base = FilePath::new(&root.identifier).parent().unwrap().to_path_buf();
    let label = |l: &Layer| relative(&l.identifier, &base);
    let payloads = match o.payloads {
        None => Payloads::All,
        Some((want, s)) if s.starts_with('/') => {
            Payloads::Matching(Arc::new(move |p: &Path| p.to_string().starts_with(&s) == want))
        }
        Some((want, s)) => Payloads::Matching(Arc::new(move |p: &Path| p.to_string().contains(&s) == want)),
    };
    let cache =
        Cache::with_options(store.clone(), &root, session.as_ref(), payloads, o.fallbacks, Default::default());
    let rule = "-".repeat(72);
    let mut out = format!("{rule}\nLayer Stack:\n");
    for l in &cache.layer_stack().layers {
        let _ = writeln!(out, "     {}", label(&l.layer));
    }
    out.push('\n');
    for e in &cache.layer_stack().errors {
        eprintln!("{e}");
    }

    let children = |p: &Path| -> Vec<Path> {
        cache.prim_index(p).child_names().0.into_iter().rev().map(|n| p.child(n)).collect()
    };
    let mut todo = children(&Path::root());
    while let Some(p) = todo.pop() {
        let ix = cache.prim_index(&p);
        let _ = writeln!(out, "{rule}\nResults for composing <{p}>\n\nPrim Stack:");
        for (i, k) in ix.sites() {
            let n = &ix.nodes()[i];
            let _ = writeln!(out, "    {:<20} {}", label(&n.stack().layers[k].layer), n.path());
        }
        if ix.nodes().iter().any(|n| {
            !n.map_to_parent.offset.is_identity() || n.stack().layers.iter().any(|l| !l.offset.is_identity())
        }) {
            out += "\nTime Offsets:\n";
            for n in ix.nodes() {
                let _ = writeln!(
                    out,
                    "    {:<20} {:<15} {:<10} (offset={:.2}, scale={:.2})",
                    label(&n.stack().layers[0].layer),
                    n.path().to_string(),
                    n.arc.name(),
                    n.map_to_root.offset.offset,
                    n.map_to_root.offset.scale
                );
                for l in n.stack().layers.iter().filter(|l| !l.offset.is_identity()) {
                    let _ = writeln!(
                        out,
                        "        {:<32} {:<10} (offset={:.2}, scale={:.2})",
                        label(&l.layer),
                        "sublayer",
                        l.offset.offset,
                        l.offset.scale
                    );
                }
            }
        }
        let mut selections = BTreeMap::new();
        for (set, sel) in ix.nodes().iter().filter_map(|n| n.path().variant_selection()) {
            selections.entry(set.clone()).or_insert_with(|| sel.clone());
        }
        if !selections.is_empty() {
            out += "\nVariant Selections:\n";
            for (a, b) in selections {
                let _ = writeln!(out, "    {{{a} = {b}}}");
            }
        }
        let (names, banned) = ix.child_names();
        if !names.is_empty() {
            let _ = writeln!(out, "\nChild names:\n     {}", list(&names));
        }
        if !banned.is_empty() {
            let v: Vec<Token> = banned.into_iter().collect();
            let _ = writeln!(out, "\nProhibited child names:\n     {}", list(&v));
        }
        let props = ix.property_names();
        if !props.is_empty() {
            let _ = writeln!(out, "\nProperty names:\n     {}", list(&props));
        }
        let mut errors = ix.errors.clone();
        let (mut stacks, mut targets, mut connections, mut deleted) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for name in &props {
            let sites = ix.property_sites(name, &mut errors);
            let path = p.property(name.clone());
            let Some(&(i, k)) = sites.first() else { continue };
            let n = &ix.nodes()[i];
            let ty = n.stack().layers[k].data.spec(&n.path().property(name.clone())).unwrap().ty;
            let ok = |i, a: &Path, t: &Path| !cache.is_class_target_on_instance(&ix, i, a, t);
            if let Some(t) = ix.targets_where(name, ok) {
                for (a, _) in t.invalid {
                    errors.push(format!("<{path}>: target <{a}> is not valid here"));
                }
                let m = if ty == SpecType::Attribute { &mut connections } else { &mut targets };
                if !t.paths.is_empty() {
                    m.insert(path.clone(), t.paths);
                }
                if !t.deleted.is_empty() {
                    deleted.insert(path.clone(), t.deleted);
                }
            }
            stacks.insert(path, sites);
        }
        if !stacks.is_empty() {
            out += "\nProperty stacks:\n";
            for (path, sites) in &stacks {
                let _ = writeln!(out, "{path}:");
                for &(i, k) in sites {
                    let n = &ix.nodes()[i];
                    let _ = writeln!(
                        out,
                        "    {:<20} {}",
                        label(&n.stack().layers[k].layer),
                        n.path().property(path.name_token())
                    );
                }
            }
        }
        section(&mut out, "Relationship targets", &targets);
        section(&mut out, "Attribute connections", &connections);
        section(&mut out, "Deleted target paths", &deleted);
        out.push('\n');
        for e in errors {
            eprintln!("{p}: {e}");
        }
        todo.extend(children(&p));
    }
    Ok(out)
}
