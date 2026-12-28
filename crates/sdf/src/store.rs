//! Finding and opening layers: asset path resolution in the style of
//! `ArDefaultResolver`, package-relative paths, and a cache so each layer is
//! loaded once.

use crate::zip::{read_zip, ZipEntry};
use crate::{parse_usda, parse_usdc, Layer, LayerData};
use std::collections::HashMap;
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex};

const ARGS: &str = ":SDF_FORMAT_ARGS:";

/// Lexically normalize a path: drop `.` and fold `..`.
pub fn normalize(p: &str) -> String {
    let abs = p.starts_with('/');
    let mut out: Vec<&str> = vec![];
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => match out.last() {
                Some(&"..") | None if !abs => out.push(".."),
                None => {}
                Some(_) => {
                    out.pop();
                }
            },
            c => out.push(c),
        }
    }
    let s = out.join("/");
    match (abs, s.is_empty()) {
        (true, _) => format!("/{s}"),
        (false, true) => ".".into(),
        _ => s,
    }
}

/// Join `path` onto the directory that holds `anchor`.
fn anchored(anchor: &str, path: &str) -> String {
    let dir = anchor.rfind('/').map_or("", |i| &anchor[..=i]);
    normalize(&format!("{dir}{path}"))
}

/// Split `pkg.usdz[inner.usd]` at the innermost package.
pub fn split_package(p: &str) -> Option<(String, String)> {
    let body = p.strip_suffix(']')?;
    // `a[b[c]]` holds c inside a[b].
    let depth = p.len() - p.trim_end_matches(']').len();
    let open = body.match_indices('[').map(|(i, _)| i).next_back()?;
    let inner = body[open + 1..].trim_end_matches(']');
    Some((format!("{}{}", &p[..open], "]".repeat(depth - 1)), inner.to_string()))
}
pub fn join_package(pkg: &str, inner: &str) -> String {
    match pkg.strip_suffix(']') {
        Some(_) => {
            let n = pkg.len() - pkg.trim_end_matches(']').len();
            format!("{}[{inner}]{}", &pkg[..pkg.len() - n], "]".repeat(n))
        }
        None => format!("{pkg}[{inner}]"),
    }
}

fn is_package(p: &str) -> bool {
    p.trim_end_matches(']').to_ascii_lowercase().ends_with(".usdz")
}

#[derive(Default)]
pub struct LayerStore {
    search_paths: Vec<String>,
    layers: Mutex<HashMap<String, Result<Arc<Layer>, String>>>,
    packages: Mutex<HashMap<String, Option<Arc<Package>>>>,
}

struct Package {
    bytes: Vec<u8>,
    entries: Vec<ZipEntry>,
}
impl Package {
    fn get(&self, name: &str) -> Option<&[u8]> {
        self.entries.iter().find(|e| e.name == name).map(|e| &self.bytes[e.range.clone()])
    }
}

impl LayerStore {
    /// `search_paths` play the part of `PXR_AR_DEFAULT_SEARCH_PATH`.
    pub fn new(search_paths: Vec<String>) -> Self {
        LayerStore { search_paths, ..Default::default() }
    }

    fn package(&self, path: &str) -> Option<Arc<Package>> {
        if let Some(p) = self.packages.lock().unwrap().get(path) {
            return p.clone();
        }
        let load = || {
            let bytes = match split_package(path) {
                Some((outer, inner)) => self.package(&outer)?.get(&inner)?.to_vec(),
                None => std::fs::read(path).ok()?,
            };
            let entries = read_zip(&bytes)?;
            Some(Arc::new(Package { bytes, entries }))
        };
        let p = load();
        self.packages.lock().unwrap().insert(path.into(), p.clone());
        p
    }
    /// The first file of a package, following nested packages down to an
    /// actual layer.
    fn package_root(&self, path: &str) -> Option<String> {
        let first = self.package(path)?.entries.first()?.name.clone();
        let p = join_package(path, &first);
        if is_package(&first) { self.package_root(&p) } else { Some(p) }
    }

    /// Location of an existing asset, or `None`.
    pub fn resolve(&self, path: &str) -> Option<String> {
        if path.is_empty() {
            return None;
        }
        if let Some((pkg, inner)) = split_package(path) {
            let pkg = self.resolve(&pkg)?;
            return self.package(&pkg)?.get(&inner).map(|_| join_package(&pkg, &inner));
        }
        let absolute = |p: &str| -> Option<String> {
            let p = if p.starts_with('/') { p.to_string() } else {
                format!("{}/{p}", std::env::current_dir().ok()?.to_str()?)
            };
            let p = normalize(&p);
            FsPath::new(&p).exists().then_some(p)
        };
        absolute(path).or_else(|| {
            let searchable = !path.starts_with(['/', '.']);
            let mut dirs = self.search_paths.iter().filter(|_| searchable);
            dirs.find_map(|d| absolute(&format!("{d}/{path}")))
        })
    }

    /// The identifier an asset path has when it is written in `anchor`.
    pub fn identifier(&self, anchor: &Layer, path: &str) -> String {
        let (path, args) = path.split_once(ARGS).map_or((path, None), |(p, a)| (p, Some(a)));
        let id = self.identifier_impl(anchor, path);
        args.map_or(id.clone(), |a| format!("{id}{ARGS}{a}"))
    }
    fn identifier_impl(&self, anchor: &Layer, path: &str) -> String {
        let at = anchor.identifier.split(ARGS).next().unwrap_or("");
        if path.is_empty() || path.starts_with("anon:") {
            return path.into();
        }
        if let Some((pkg, inner)) = split_package(path) {
            return join_package(&self.identifier_impl(anchor, &pkg), &inner);
        }
        let searchable = !path.starts_with(['.', '/']);
        let inside = if is_package(at) { self.package_root(at) } else { split_package(at).map(|_| at.into()) };
        if let Some((pkg, inner)) = inside.as_deref().and_then(split_package) {
            if !path.starts_with('/') {
                let near = join_package(&pkg, &anchored(&inner, path));
                if !searchable || self.resolve(&near).is_some() {
                    return near;
                }
                if let Some((p, root)) = self.package_root(&pkg).as_deref().and_then(split_package) {
                    let near = join_package(&p, &anchored(&root, path));
                    if self.resolve(&near).is_some() {
                        return near;
                    }
                }
            }
        }
        if anchor.is_anonymous() || path.starts_with('/') || !at.starts_with('/') {
            return normalize(path);
        }
        let near = anchored(at, path);
        // Look next to the anchor first, then fall back to searching.
        if searchable && self.resolve(&near).is_none() { normalize(path) } else { near }
    }

    /// Resolve an asset path authored in `anchor`, for value resolution.
    pub fn resolve_from(&self, anchor: &Layer, path: &str) -> Option<String> {
        let id = self.identifier(anchor, path);
        let (path, args) = id.find(ARGS).map_or((id.as_str(), ""), |i| id.split_at(i));
        Some(self.resolve(path)? + args)
    }

    /// Open a layer by path. Repeated opens return the same layer.
    pub fn open(&self, path: &str) -> Result<Arc<Layer>, String> {
        let (bare, args) = path.split_once(ARGS).map_or((path, None), |(p, a)| (p, Some(a)));
        if let Some(l) = self.layers.lock().unwrap().get(path) {
            return l.clone();
        }
        let resolved = self.resolve(bare).ok_or_else(|| format!("could not open asset @{bare}@"))?;
        let key = args.map_or(resolved.clone(), |a| format!("{resolved}{ARGS}{a}"));
        if let Some(l) = self.layers.lock().unwrap().get(&key) {
            return l.clone();
        }
        let loaded = self.load(&resolved).map(|d| Layer::new(key.clone(), d));
        // Another thread may have finished first; everyone uses its copy.
        self.layers.lock().unwrap().entry(key).or_insert(loaded).clone()
    }

    /// Every layer opened so far, by identifier.
    pub fn layers(&self) -> Vec<Arc<Layer>> {
        let mut v: Vec<Arc<Layer>> = self.layers.lock().unwrap().values().flatten().cloned().collect();
        v.sort_by(|a, b| a.identifier.cmp(&b.identifier));
        v.dedup_by(|a, b| Arc::ptr_eq(a, b));
        v
    }
    /// Make a layer that was built in memory available by its identifier.
    pub fn insert(&self, layer: &Arc<Layer>) {
        self.layers.lock().unwrap().insert(layer.identifier.clone(), Ok(layer.clone()));
    }

    fn load(&self, resolved: &str) -> Result<LayerData, String> {
        let ext = resolved.trim_end_matches(']').rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "usd" | "usda" | "usdc" | "usdz" | "sdf") {
            return Err(format!("@{resolved}@: no file format for .{ext}"));
        }
        let target = if is_package(resolved) {
            self.package_root(resolved).ok_or_else(|| format!("@{resolved}@ is not a valid package"))?
        } else {
            resolved.to_string()
        };
        let bytes = match split_package(&target) {
            Some((pkg, inner)) => {
                let p = self.package(&pkg).ok_or("bad package")?;
                p.get(&inner).ok_or("missing from package")?.to_vec()
            }
            None => std::fs::read(&target).map_err(|e| format!("@{resolved}@: {e}"))?,
        };
        read_layer(&bytes).map_err(|e| format!("@{resolved}@: {e}"))
    }
}

/// Parse layer data in either format, telling them apart by their first bytes.
pub fn read_layer(b: &[u8]) -> Result<LayerData, String> {
    if b.starts_with(b"PXR-USDC") {
        parse_usdc(b).map_err(|e| e.to_string())
    } else if b.starts_with(b"#usda") || b.starts_with(b"#sdf") {
        parse_usda(b).map_err(|e| e.to_string())
    } else {
        Err("not a USD layer".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(normalize("/a/./b/../c"), "/a/c");
        assert_eq!(normalize("../a/../b"), "../b");
        assert_eq!(anchored("/x/y/z.usd", "../w.usd"), "/x/w.usd");
        assert_eq!(split_package("/a.usdz[b.usd]"), Some(("/a.usdz".into(), "b.usd".into())));
        assert_eq!(split_package("/a.usdz[b.usdz[c.usd]]"), Some(("/a.usdz[b.usdz]".into(), "c.usd".into())));
        assert_eq!(join_package("/a.usdz[b.usdz]", "c.usd"), "/a.usdz[b.usdz[c.usd]]");
        assert_eq!(split_package("/a.usd"), None);
    }
}

/// Save a layer in the format its file name calls for: text for `.usda`,
/// binary for `.usdc` and `.usd`.
pub fn save_layer(data: &LayerData, path: &str) -> Result<(), String> {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let bytes = match ext.as_str() {
        "usda" | "sdf" => crate::write_usda(data).into_bytes(),
        "usdc" | "usd" => crate::write_usdc(data),
        _ => return Err(format!("{path}: name it .usda, .usdc or .usd")),
    };
    std::fs::write(path, bytes).map_err(|e| format!("{path}: {e}"))
}
