use crate::unicode::{is_ident_continue, is_ident_start};
use crate::Token;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Location of an object in scene description, the counterpart of `SdfPath`.
///
/// A path is a chain of shared, immutable elements with a cached hash, so
/// clones, parents and equality checks are cheap. The default value is the
/// empty path.
#[derive(Clone, Default)]
pub struct Path(Option<Arc<Node>>);

struct Node {
    parent: Path,
    elem: Elem,
    hash: u64,
    depth: u32,
    flags: u8,
}

const ABSOLUTE: u8 = 1;
const HAS_VARIANT: u8 = 2;
const HAS_TARGET: u8 = 4;
/// At or below a property element.
const PROPERTY: u8 = 8;

// Variant order matters: it defines how sibling elements sort.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Elem {
    AbsRoot,
    RelRoot,
    Prop(Token),
    Target(Path),
    RelAttr(Token),
    Mapper(Path),
    MapperArg(Token),
    Expression,
    Prim(Token),
    Variant(Token, Token),
}

impl Path {
    pub const EMPTY: Path = Path(None);

    fn make(parent: Path, elem: Elem) -> Path {
        let mut h = std::hash::DefaultHasher::new();
        elem.hash(&mut h);
        let (ph, depth, mut flags) = match &parent.0 {
            Some(p) => (p.hash, p.depth + 1, p.flags),
            None => (0, 0, 0),
        };
        h.write_u64(ph);
        flags |= match &elem {
            Elem::AbsRoot => ABSOLUTE,
            Elem::Variant(..) => HAS_VARIANT,
            Elem::Target(_) | Elem::Mapper(_) => HAS_TARGET | PROPERTY,
            Elem::Prop(_) | Elem::RelAttr(_) => PROPERTY,
            _ => 0,
        };
        Path(Some(Arc::new(Node { parent, elem, hash: h.finish(), depth, flags })))
    }

    /// `/`
    pub fn root() -> Path {
        static R: std::sync::LazyLock<Path> =
            std::sync::LazyLock::new(|| Path::make(Path::EMPTY, Elem::AbsRoot));
        R.clone()
    }
    /// `.`
    pub fn relative_root() -> Path {
        static R: std::sync::LazyLock<Path> =
            std::sync::LazyLock::new(|| Path::make(Path::EMPTY, Elem::RelRoot));
        R.clone()
    }

    /// Parse a path, or `None` if the text is not well formed.
    pub fn parse(s: &str) -> Option<Path> {
        let mut p = PathParser { s, i: 0 };
        let r = p.path()?;
        (p.i == s.len()).then_some(r)
    }
    /// Parse a path that is known to be valid. Bad text gives the empty path.
    pub fn new(s: &str) -> Path {
        Path::parse(s).unwrap_or_default()
    }

    fn node(&self) -> Option<&Node> {
        self.0.as_deref()
    }
    fn flag(&self, f: u8) -> bool {
        self.node().is_some_and(|n| n.flags & f != 0)
    }
    pub fn elem(&self) -> Option<&Elem> {
        self.node().map(|n| &n.elem)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    pub fn is_absolute(&self) -> bool {
        self.flag(ABSOLUTE)
    }
    pub fn is_root(&self) -> bool {
        matches!(self.elem(), Some(Elem::AbsRoot))
    }
    pub fn is_prim(&self) -> bool {
        matches!(self.elem(), Some(Elem::Prim(_) | Elem::RelRoot))
    }
    pub fn is_root_or_prim(&self) -> bool {
        self.is_root() || self.is_prim()
    }
    /// A prim directly under `/`.
    pub fn is_root_prim(&self) -> bool {
        self.node().is_some_and(|n| n.depth == 1 && n.flags & ABSOLUTE != 0) && self.is_prim()
    }
    pub fn is_variant_selection(&self) -> bool {
        matches!(self.elem(), Some(Elem::Variant(..)))
    }
    pub fn is_prim_or_variant(&self) -> bool {
        self.is_prim() || self.is_variant_selection()
    }
    /// Any property path, including relational attributes.
    pub fn is_property(&self) -> bool {
        matches!(self.elem(), Some(Elem::Prop(_) | Elem::RelAttr(_)))
    }
    pub fn is_prim_property(&self) -> bool {
        matches!(self.elem(), Some(Elem::Prop(_)))
    }
    pub fn is_target(&self) -> bool {
        matches!(self.elem(), Some(Elem::Target(_)))
    }
    pub fn has_variant_selection(&self) -> bool {
        self.flag(HAS_VARIANT)
    }
    pub fn has_target(&self) -> bool {
        self.flag(HAS_TARGET)
    }
    /// Number of elements below the root.
    pub fn depth(&self) -> usize {
        self.node().map_or(0, |n| n.depth as usize)
    }

    pub fn parent(&self) -> Path {
        let Some(n) = self.node() else { return Path::EMPTY };
        match &n.elem {
            Elem::RelRoot => Path::make(n.parent_or_self(self), Elem::Prim("..".into())),
            Elem::Prim(t) if t == ".." => Path::make(self.clone(), Elem::Prim("..".into())),
            _ => n.parent.clone(),
        }
    }

    /// Name of the last prim, property or relational attribute element.
    pub fn name(&self) -> &str {
        match self.elem() {
            Some(Elem::Prim(t) | Elem::Prop(t) | Elem::RelAttr(t) | Elem::MapperArg(t)) => t,
            _ => "",
        }
    }
    pub fn name_token(&self) -> Token {
        match self.elem() {
            Some(Elem::Prim(t) | Elem::Prop(t) | Elem::RelAttr(t) | Elem::MapperArg(t)) => {
                t.clone()
            }
            _ => Token::default(),
        }
    }
    /// The `(set, variant)` pair of a variant selection path.
    pub fn variant_selection(&self) -> Option<(&Token, &Token)> {
        match self.elem() {
            Some(Elem::Variant(a, b)) => Some((a, b)),
            _ => None,
        }
    }
    /// The innermost embedded target path.
    pub fn target_path(&self) -> Path {
        let mut p = self;
        while let Some(n) = p.node() {
            if let Elem::Target(t) | Elem::Mapper(t) = &n.elem {
                return t.clone();
            }
            p = &n.parent;
        }
        Path::EMPTY
    }

    pub fn child(&self, name: impl Into<Token>) -> Path {
        if self.is_empty() {
            return Path::EMPTY;
        }
        Path::make(self.clone(), Elem::Prim(name.into()))
    }
    pub fn property(&self, name: impl Into<Token>) -> Path {
        if self.is_empty() {
            return Path::EMPTY;
        }
        Path::make(self.clone(), Elem::Prop(name.into()))
    }
    pub fn variant(&self, set: impl Into<Token>, sel: impl Into<Token>) -> Path {
        if self.is_empty() {
            return Path::EMPTY;
        }
        Path::make(self.clone(), Elem::Variant(set.into(), sel.into()))
    }
    pub fn target(&self, t: Path) -> Path {
        if self.is_empty() || t.is_empty() {
            return Path::EMPTY;
        }
        Path::make(self.clone(), Elem::Target(t))
    }
    pub fn append(&self, e: Elem) -> Path {
        if self.is_empty() {
            return Path::EMPTY;
        }
        Path::make(self.clone(), e)
    }

    /// This path and its ancestors, starting from itself.
    pub fn ancestors(&self) -> impl Iterator<Item = &Path> {
        std::iter::successors(Some(self), |p| p.node().map(|n| &n.parent)).filter(|p| !p.is_empty())
    }
    fn ancestor_at(&self, depth: usize) -> &Path {
        let mut p = self;
        while let Some(n) = p.node() {
            if n.depth as usize <= depth {
                break;
            }
            p = &n.parent;
        }
        p
    }

    pub fn has_prefix(&self, prefix: &Path) -> bool {
        match (self.node(), prefix.node()) {
            (Some(a), Some(b)) => a.depth >= b.depth && self.ancestor_at(prefix.depth()) == prefix,
            _ => false,
        }
    }

    /// The path of the owning prim, without variant selections at the end.
    pub fn prim_path(&self) -> Path {
        let mut p = self;
        while let Some(n) = p.node() {
            if matches!(n.elem, Elem::Prim(_) | Elem::RelRoot | Elem::AbsRoot) {
                break;
            }
            p = &n.parent;
        }
        p.clone()
    }
    /// The owning prim, keeping any trailing variant selections.
    pub fn prim_or_variant_path(&self) -> Path {
        let mut p = self;
        while p.flag(PROPERTY) {
            p = &p.node().unwrap().parent;
        }
        p.clone()
    }

    /// Replace the leading `old` with `new`, also inside embedded targets.
    pub fn replace_prefix(&self, old: &Path, new: &Path) -> Path {
        self.replace_impl(old, new, true)
    }
    /// As [`Path::replace_prefix`], but leaves embedded targets alone.
    pub fn replace_prefix_keep_targets(&self, old: &Path, new: &Path) -> Path {
        self.replace_impl(old, new, false)
    }
    fn replace_impl(&self, old: &Path, new: &Path, targets: bool) -> Path {
        if self == old {
            return new.clone();
        }
        if old == new {
            return self.clone();
        }
        let Some(n) = self.node() else { return Path::EMPTY };
        let fix_targets = targets && n.flags & HAS_TARGET != 0;
        if !fix_targets && n.depth <= old.depth() as u32 {
            return self.clone();
        }
        if n.parent.is_empty() {
            return self.clone();
        }
        let parent = n.parent.replace_impl(old, new, targets);
        if parent.is_empty() {
            return Path::EMPTY;
        }
        let elem = match &n.elem {
            Elem::Target(t) if targets => Elem::Target(t.replace_impl(old, new, targets)),
            Elem::Mapper(t) if targets => Elem::Mapper(t.replace_impl(old, new, targets)),
            e => e.clone(),
        };
        if parent == n.parent && elem == n.elem {
            self.clone()
        } else {
            Path::make(parent, elem)
        }
    }

    /// Remove every variant selection.
    pub fn strip_variants(&self) -> Path {
        if !self.has_variant_selection() {
            return self.clone();
        }
        let n = self.node().unwrap();
        let parent = n.parent.strip_variants();
        match n.elem {
            Elem::Variant(..) => parent,
            _ => Path::make(parent, n.elem.clone()),
        }
    }

    /// Resolve a relative path against `anchor`, which must be absolute.
    /// Embedded targets are resolved the same way.
    pub fn make_absolute(&self, anchor: &Path) -> Path {
        if self.is_empty() || (self.is_absolute() && !self.has_target()) {
            return self.clone();
        }
        let mut chain: Vec<&Path> = self.ancestors().collect();
        chain.reverse();
        let mut out = if self.is_absolute() { Path::root() } else { anchor.strip_variants() };
        for p in &chain[1..] {
            match p.elem().unwrap() {
                Elem::Target(t) => out = out.target(t.make_absolute(anchor)),
                Elem::Mapper(t) => out = out.append(Elem::Mapper(t.make_absolute(anchor))),
                Elem::Prim(t) if t == ".." => {
                    if out.is_root() {
                        return Path::EMPTY;
                    }
                    out = out.parent();
                }
                e => out = Path::make(out, e.clone()),
            }
        }
        out
    }

    pub fn common_prefix(&self, o: &Path) -> Path {
        let d = self.depth().min(o.depth());
        let (mut a, mut b) = (self.ancestor_at(d), o.ancestor_at(d));
        while a != b {
            match (a.node(), b.node()) {
                (Some(x), Some(y)) => (a, b) = (&x.parent, &y.parent),
                _ => return Path::EMPTY,
            }
        }
        a.clone()
    }

    pub fn is_valid_identifier(s: &str) -> bool {
        let mut c = s.chars();
        c.next().is_some_and(is_ident_start) && c.all(is_ident_continue)
    }
    pub fn is_valid_namespaced_identifier(s: &str) -> bool {
        !s.is_empty() && s.split(':').all(Path::is_valid_identifier)
    }
    pub fn is_valid_variant_identifier(s: &str) -> bool {
        s.strip_prefix('.')
            .unwrap_or(s)
            .chars()
            .all(|c| is_ident_continue(c) || c == '|' || c == '-')
    }

    fn write(&self, out: &mut String) {
        let Some(n) = self.node() else { return };
        match &n.elem {
            Elem::AbsRoot => out.push('/'),
            Elem::RelRoot => out.push('.'),
            e => {
                // A relative root is implied by whatever follows it.
                if !matches!(n.parent.elem(), Some(Elem::RelRoot)) {
                    n.parent.write(out);
                }
                match e {
                    Elem::Prim(t) => {
                        if matches!(n.parent.elem(), Some(Elem::Prim(_))) {
                            out.push('/');
                        }
                        out.push_str(t);
                    }
                    Elem::Variant(s, v) => {
                        out.push('{');
                        out.push_str(s);
                        out.push('=');
                        out.push_str(v);
                        out.push('}');
                    }
                    Elem::Prop(t) | Elem::RelAttr(t) | Elem::MapperArg(t) => {
                        if matches!(n.parent.elem(), Some(Elem::Prim(p)) if p == "..") {
                            out.push('/');
                        }
                        out.push('.');
                        out.push_str(t);
                    }
                    Elem::Target(t) => {
                        out.push('[');
                        t.write(out);
                        out.push(']');
                    }
                    Elem::Mapper(t) => {
                        out.push_str(".mapper[");
                        t.write(out);
                        out.push(']');
                    }
                    Elem::Expression => out.push_str(".expression"),
                    Elem::AbsRoot | Elem::RelRoot => {}
                }
            }
        }
    }

    /// Text of the last element alone, as crate files store it.
    pub fn element_string(&self) -> String {
        match self.elem() {
            Some(Elem::Prim(t)) => t.to_string(),
            Some(Elem::AbsRoot) => "/".into(),
            Some(Elem::RelRoot) => ".".into(),
            Some(Elem::Variant(s, v)) => format!("{{{s}={v}}}"),
            Some(Elem::Prop(t) | Elem::RelAttr(t) | Elem::MapperArg(t)) => format!(".{t}"),
            Some(Elem::Target(t)) => format!("[{t}]"),
            Some(Elem::Mapper(t)) => format!(".mapper[{t}]"),
            Some(Elem::Expression) => ".expression".into(),
            None => String::new(),
        }
    }

    /// Append an element given in [`Path::element_string`] form.
    pub fn append_element_string(&self, s: &str) -> Option<Path> {
        if self.is_empty() {
            return None;
        }
        if let Some(body) = s.strip_prefix('{') {
            let (set, sel) = body.strip_suffix('}')?.split_once('=')?;
            return Some(self.variant(set, sel));
        }
        if let Some(body) = s.strip_prefix('[') {
            return Some(self.target(Path::parse(body.strip_suffix(']')?)?));
        }
        if s == ".expression" {
            return Some(self.append(Elem::Expression));
        }
        if let Some(body) = s.strip_prefix(".mapper[") {
            return Some(self.append(Elem::Mapper(Path::parse(body.strip_suffix(']')?)?)));
        }
        if let Some(name) = s.strip_prefix('.') {
            return Some(match self.elem()? {
                Elem::Target(_) => self.append(Elem::RelAttr(name.into())),
                Elem::Mapper(_) => self.append(Elem::MapperArg(name.into())),
                _ => self.property(name),
            });
        }
        Some(self.child(s))
    }
}

impl Node {
    fn parent_or_self(&self, me: &Path) -> Path {
        if self.parent.is_empty() { me.clone() } else { self.parent.clone() }
    }
}

impl PartialEq for Path {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                Arc::ptr_eq(a, b)
                    || (a.hash == b.hash
                        && a.depth == b.depth
                        && a.elem == b.elem
                        && a.parent == b.parent)
            }
            _ => false,
        }
    }
}
impl Eq for Path {}
impl Hash for Path {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u64(self.node().map_or(0, |n| n.hash));
    }
}
impl PartialOrd for Path {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Path {
    /// Same order as `SdfPath::operator<`: absolute before relative, a prim's
    /// properties before its children, then names byte by byte.
    fn cmp(&self, o: &Self) -> Ordering {
        if self == o {
            return Ordering::Equal;
        }
        match (self.is_empty(), o.is_empty()) {
            (true, _) => return Ordering::Less,
            (_, true) => return Ordering::Greater,
            _ => {}
        }
        match (self.is_absolute(), o.is_absolute()) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let d = self.depth().min(o.depth());
        let (mut a, mut b) = (self.ancestor_at(d), o.ancestor_at(d));
        if a == b {
            return self.depth().cmp(&o.depth());
        }
        loop {
            let (x, y) = (a.node().unwrap(), b.node().unwrap());
            if x.parent == y.parent {
                return x.elem.cmp(&y.elem);
            }
            (a, b) = (&x.parent, &y.parent);
        }
    }
}
impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = String::new();
        self.write(&mut s);
        f.write_str(&s)
    }
}
impl fmt::Debug for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{self}>")
    }
}

/// Recursive-descent form of the grammar in `sdf/pathParser.h`.
struct PathParser<'a> {
    s: &'a str,
    i: usize,
}

impl PathParser<'_> {
    fn peek(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }
    fn eat(&mut self, t: &str) -> bool {
        let ok = self.s[self.i..].starts_with(t);
        if ok {
            self.i += t.len();
        }
        ok
    }
    fn blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.i += 1;
        }
    }
    fn take(&mut self, start: impl Fn(char) -> bool, rest: impl Fn(char) -> bool) -> Option<&str> {
        let b = self.i;
        let c = self.peek().filter(|&c| start(c))?;
        self.i += c.len_utf8();
        while let Some(c) = self.peek().filter(|&c| rest(c)) {
            self.i += c.len_utf8();
        }
        Some(&self.s[b..self.i])
    }
    fn ident(&mut self) -> Option<Token> {
        self.take(is_ident_start, is_ident_continue).map(Token::new)
    }
    fn prop_name(&mut self) -> Option<Token> {
        let b = self.i;
        self.ident()?;
        while self.eat(":") {
            self.ident()?;
        }
        Some(Token::new(&self.s[b..self.i]))
    }

    fn path(&mut self) -> Option<Path> {
        if self.eat("/") {
            let p = Path::root();
            return if self.peek().is_some_and(is_ident_start) { self.prim_elts(p) } else { Some(p) };
        }
        if self.s[self.i..].starts_with("..") {
            let mut p = Path::relative_root();
            self.i += 2;
            p = p.child("..");
            loop {
                if self.s[self.i..].starts_with("/..") {
                    self.i += 3;
                    p = p.child("..");
                } else if self.eat("/") {
                    return self.path_elts(p);
                } else {
                    return Some(p);
                }
            }
        }
        if self.peek() == Some('.') && matches!(self.s[self.i + 1..].chars().next(), None | Some(']')) {
            self.i += 1;
            return Some(Path::relative_root());
        }
        self.path_elts(Path::relative_root())
    }
    fn path_elts(&mut self, p: Path) -> Option<Path> {
        if self.peek().is_some_and(is_ident_start) { self.prim_elts(p) } else { self.prop_elts(p) }
    }
    fn prim_elts(&mut self, p: Path) -> Option<Path> {
        let mut p = p.child(self.ident()?);
        loop {
            if self.eat("/") {
                p = p.child(self.ident()?);
            } else if matches!(self.peek(), Some('{' | ' ' | '\t')) {
                let save = self.i;
                self.blanks();
                if !self.eat("{") {
                    self.i = save;
                    break;
                }
                self.blanks();
                let set: Token = self
                    .take(is_ident_start, |c| is_ident_continue(c) || c == '-')?
                    .into();
                self.blanks();
                if !self.eat("=") {
                    return None;
                }
                self.blanks();
                let b = self.i;
                self.eat(".");
                while let Some(c) =
                    self.peek().filter(|&c| is_ident_continue(c) || c == '|' || c == '-')
                {
                    self.i += c.len_utf8();
                }
                let sel = Token::new(&self.s[b..self.i]);
                self.blanks();
                if !self.eat("}") {
                    return None;
                }
                self.blanks();
                p = p.variant(set, sel);
                if self.peek().is_some_and(is_ident_start) {
                    p = p.child(self.ident()?);
                } else if self.peek() == Some('/') {
                    return None;
                }
            } else {
                break;
            }
        }
        if self.peek() == Some('.') { self.prop_elts(p) } else { Some(p) }
    }
    fn prop_elts(&mut self, p: Path) -> Option<Path> {
        if !self.eat(".") {
            return None;
        }
        let mut p = p.property(self.prop_name()?);
        while self.peek() == Some('[') {
            p = p.target(self.bracket()?);
            if !self.eat(".") {
                return Some(p);
            }
            p = p.append(Elem::RelAttr(self.prop_name()?));
        }
        if self.eat(".") {
            if self.eat("expression") {
                return Some(p.append(Elem::Expression));
            }
            if !self.eat("mapper") {
                return None;
            }
            p = p.append(Elem::Mapper(self.bracket()?));
            if self.eat(".") {
                p = p.append(Elem::MapperArg(self.ident()?));
            }
        }
        Some(p)
    }
    fn bracket(&mut self) -> Option<Path> {
        if !self.eat("[") {
            return None;
        }
        let t = self.path()?;
        self.eat("]").then_some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for s in [
            "/", "/a", "/a/b", "/a.b", "/a.b:c", "/a{v=x}", "/a{v=x}b", "/a{v=}", "/a{v=x}{w=y}b.c",
            "/a.b[/x]", "/a.b[/x].r", "/a.b[/x.y[/z]].r", "/a.c.expression", "/a.c.mapper[/b.d].arg",
            ".", "..", "../a", "../../a", "a", "a/b", ".p", "../.p", "/été/日本", "/a{v=.x-|y}",
        ] {
            assert_eq!(Path::parse(s).unwrap_or_else(|| panic!("{s}")).to_string(), s);
        }
        for s in ["", "//", "/a/", "a//b", "/1a", "/a{v=x}/b", "/a.", "/a.b.c", "/a[/b]", "/a b", "/a{v}"] {
            assert!(Path::parse(s).is_none(), "{s}");
        }
    }

    #[test]
    fn sorts_like_reference() {
        // Order produced by Pixar's build.
        let want = [
            "/", "/A/z", "/B", "/a", "/a.b", "/a.b[/x]", "/a.b[/x].r", "/a.c", "/a/b", "/a/c.p",
            "/a{v=}", "/a{v=x}", "/a{v=x}b", "/a{w=a}", "/a10", "/a2", "/a_", ".", "../a", "a",
        ];
        let mut got: Vec<Path> = want.iter().rev().map(|s| Path::new(s)).collect();
        got.sort();
        let got: Vec<String> = got.iter().map(|p| p.to_string()).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn editing() {
        let p = Path::new("/a/b{v=x}c.r[/a/b/d].t");
        assert_eq!(p.replace_prefix(&Path::new("/a"), &Path::new("/z")).to_string(), "/z/b{v=x}c.r[/z/b/d].t");
        assert_eq!(p.strip_variants().to_string(), "/a/b/c.r[/a/b/d].t");
        assert_eq!(p.prim_path().to_string(), "/a/b{v=x}c");
        assert_eq!(p.target_path().to_string(), "/a/b/d");
        assert_eq!(Path::new("../x.y").make_absolute(&Path::new("/a/b")).to_string(), "/a/x.y");
        assert_eq!(
            Path::new("/r.a[../t]").make_absolute(&Path::new("/p/q")).to_string(),
            "/r.a[/p/t]"
        );
        assert!(Path::new("../../x").make_absolute(&Path::new("/a")).is_empty());
        assert_eq!(Path::new("/a/b/c").common_prefix(&Path::new("/a/b.x")).to_string(), "/a/b");
        assert!(Path::new("/a/b").has_prefix(&Path::root()));
        assert!(!Path::new("/ab").has_prefix(&Path::new("/a")));
    }
}
