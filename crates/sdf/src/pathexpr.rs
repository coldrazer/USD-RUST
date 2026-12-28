//! Path expressions: `/World//Lamp* - /World/Off`, with `~`, `+`, `&`, `-`,
//! juxtaposition for union, and `%ref` references. Handles parsing, printing
//! and re-anchoring; predicates between braces are carried as text.

use crate::Path;

#[derive(Clone, PartialEq, Debug)]
pub enum Expr {
    Complement(Box<Expr>),
    /// Operator and operands. The operator is one of `' '`, `'+'`, `'&'`, `'-'`.
    Binary(char, Box<Expr>, Box<Expr>),
    /// `%path:name`, or `%_` for the weaker expression.
    Ref { path: String, name: String },
    Pattern(String),
}

/// Lower binds tighter, in the reference's order.
fn precedence(op: char) -> u8 {
    match op {
        '~' => 0,
        ' ' => 1,
        '+' => 2,
        '&' => 3,
        _ => 4,
    }
}

impl Expr {
    /// Parse; the outer `Option` is failure and the inner one an empty
    /// expression.
    pub fn parse(s: &str) -> Option<Option<Expr>> {
        let c: Vec<char> = s.chars().collect();
        let mut p = P { c: &c, i: 0 };
        p.ws();
        if p.i == c.len() {
            return Some(None);
        }
        let e = p.binary(4)?;
        p.ws();
        (p.i == c.len()).then_some(Some(e))
    }

    fn op(&self) -> Option<char> {
        match self {
            Expr::Complement(_) => Some('~'),
            Expr::Binary(o, ..) => Some(*o),
            _ => None,
        }
    }

    pub fn text(&self) -> String {
        // A child is parenthesized when it binds more loosely than its parent,
        // or equally loosely on the right-hand side.
        let sub = |e: &Expr, parent: char, right: bool| {
            let t = e.text();
            match e.op().map(precedence) {
                Some(p) if p > precedence(parent) || (p == precedence(parent) && right && parent != '~') => {
                    format!("({t})")
                }
                _ => t,
            }
        };
        match self {
            Expr::Complement(a) => format!("~{}", sub(a, '~', false)),
            Expr::Binary(o, a, b) => {
                let o_text = if *o == ' ' { " ".to_string() } else { format!(" {o} ") };
                format!("{}{o_text}{}", sub(a, *o, false), sub(b, *o, true))
            }
            Expr::Ref { path, name } if name == "_" => format!("%{path}_"),
            Expr::Ref { path, name } => format!("%{path}:{name}"),
            Expr::Pattern(p) => p.clone(),
        }
    }

    /// Rewrite every path prefix, in patterns and references alike.
    pub fn map_paths(&self, f: &dyn Fn(&Path) -> Option<Path>) -> Option<Expr> {
        Some(match self {
            Expr::Complement(a) => Expr::Complement(Box::new(a.map_paths(f)?)),
            Expr::Binary(o, a, b) => match (a.map_paths(f), b.map_paths(f)) {
                (Some(a), Some(b)) => Expr::Binary(*o, Box::new(a), Box::new(b)),
                // Unmappable terms match nothing.
                (Some(a), None) if *o != '&' => a,
                (None, Some(b)) if *o == ' ' || *o == '+' => b,
                _ => return None,
            },
            Expr::Ref { path, name } if !path.is_empty() => {
                Expr::Ref { path: f(&Path::parse(path)?)?.to_string(), name: name.clone() }
            }
            Expr::Ref { .. } => self.clone(),
            // These match anywhere, so there is no location to map.
            Expr::Pattern(p) if p.starts_with("//") => self.clone(),
            Expr::Pattern(p) => {
                let (prefix, rest) = split_prefix(p);
                let q = f(&prefix)?;
                let t = q.to_string();
                Expr::Pattern(if q.is_root() && rest.starts_with('/') {
                    rest.to_string()
                } else if rest.is_empty() || rest.starts_with(['/', '.', '{']) {
                    t + rest
                } else {
                    format!("{}/{rest}", t.trim_end_matches('/'))
                })
            }
        })
    }
}

/// Split a pattern into its literal leading path and the globbed remainder.
pub fn split_prefix(p: &str) -> (Path, &str) {
    let mut end = 0;
    let mut start = 0;
    if p.starts_with('/') && !p.starts_with("//") {
        start = 1;
        end = 1;
    } else if p.starts_with(".//") {
        return (Path::relative_root(), &p[1..]);
    }
    if p.starts_with("//") {
        return (Path::root(), p);
    }
    loop {
        let n = p[start..].find(['/', '{']).map_or(p.len(), |n| start + n);
        let part = &p[start..n];
        if part.is_empty() || part.contains(['*', '?', '[']) {
            break;
        }
        end = n;
        if n == p.len() || p[n..].starts_with("//") || p[n..].starts_with('{') {
            break;
        }
        start = n + 1;
    }
    let prefix = if end == 0 { Path::relative_root() } else { Path::parse(&p[..end]).unwrap_or_default() };
    (prefix, &p[end..])
}

/// Canonical text, or `None` if the expression does not parse.
pub fn normalize(s: &str) -> Option<String> {
    Some(Expr::parse(s)?.map(|e| e.text()).unwrap_or_default())
}

/// Anchor relative paths to `prim`.
pub fn make_absolute(s: &str, prim: &Path) -> String {
    match Expr::parse(s).flatten() {
        Some(e) => e
            .map_paths(&|p| Some(p.make_absolute(prim)).filter(|p| !p.is_empty()))
            .map(|e| e.text())
            .unwrap_or_default(),
        None => String::new(),
    }
}

struct P<'a> {
    c: &'a [char],
    i: usize,
}
impl P<'_> {
    fn ws(&mut self) {
        while self.c.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }
    fn binary(&mut self, level: u8) -> Option<Expr> {
        if level == 0 {
            return self.unary();
        }
        let mut a = self.binary(level - 1)?;
        loop {
            let save = self.i;
            self.ws();
            let op = match self.c.get(self.i) {
                Some(&c @ ('+' | '&' | '-')) => {
                    self.i += 1;
                    c
                }
                None | Some(')') => ' ',
                Some(_) if self.i > save => ' ',
                _ => {
                    self.i = save;
                    return Some(a);
                }
            };
            let at_end = matches!(self.c.get(self.i), None | Some(')')) && op == ' ';
            if at_end || precedence(op) != level {
                self.i = save;
                return Some(a);
            }
            self.ws();
            a = Expr::Binary(op, Box::new(a), Box::new(self.binary(level - 1)?));
        }
    }
    fn unary(&mut self) -> Option<Expr> {
        match self.c.get(self.i)? {
            '~' => {
                self.i += 1;
                self.ws();
                Some(Expr::Complement(Box::new(self.unary()?)))
            }
            '(' => {
                self.i += 1;
                self.ws();
                let e = self.binary(4)?;
                self.ws();
                if self.c.get(self.i) != Some(&')') {
                    return None;
                }
                self.i += 1;
                Some(e)
            }
            '%' => {
                self.i += 1;
                let b = self.i;
                while self.c.get(self.i).is_some_and(|c| !c.is_whitespace() && !"()+&-~".contains(*c)) {
                    self.i += 1;
                }
                let t: String = self.c[b..self.i].iter().collect();
                if t == "_" {
                    return Some(Expr::Ref { path: String::new(), name: t });
                }
                let (path, name) = t.split_once(':')?;
                Path::is_valid_namespaced_identifier(name)
                    .then(|| Expr::Ref { path: path.into(), name: name.into() })
            }
            _ => {
                let b = self.i;
                let mut depth = 0;
                while let Some(&c) = self.c.get(self.i) {
                    match c {
                        '[' | '{' => depth += 1,
                        ']' | '}' => depth -= 1,
                        _ if depth > 0 => {}
                        _ if c.is_whitespace() || "()+&-~%".contains(c) => break,
                        _ => {}
                    }
                    self.i += 1;
                }
                (self.i > b && depth == 0).then(|| Expr::Pattern(self.c[b..self.i].iter().collect()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_anchor() {
        for s in ["", "/a", "/a /b", "/a + /b - /c", "~(/a /b)", "//x*{isa:Mesh}", "%_ - /a", "%/a:col /b", "/a - (/b - /c)"] {
            assert_eq!(normalize(s).as_deref(), Some(s));
        }
        assert_eq!(normalize("  /a+/b ").unwrap(), "/a + /b");
        assert_eq!(normalize("(/a"), None);
        let p = Path::new("/w/p");
        assert_eq!(make_absolute("x//y* + .//z + ../q + /abs + *", &p), "/w/p/x//y* + /w/p//z + /w/q + /abs + /w/p/*");
    }
}
