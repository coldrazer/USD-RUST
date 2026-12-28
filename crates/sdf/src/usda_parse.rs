//! Text layer parser: a hand-written recursive-descent version of the PEG in
//! `sdf/textFileFormatParser.h`, including its rules about where newlines may
//! appear.

use crate::array_edit::{ArrayEdit, Edit, END};
use crate::layer::keys::*;
use crate::schema::{self, FieldType, ValueType};
use crate::spline::*;
use crate::types::*;
use crate::unicode::{is_ident_continue, is_ident_start};
use crate::value::{bytes_to_string, quote, quote_asset, Dict, Kind, Value};
use crate::{pathexpr, LayerData, ListOp, ListOpKind, Path, Spec, Token};
use oxusd_gf::{fmt_f64, Half, Mat2d, Mat3d, Mat4d, Quat, Quatd, Quatf, Quath};
use std::sync::Arc;

/// Newest `#usda` version understood, as a minor number under 1.
pub const MAX_VERSION: u8 = 4;

#[derive(Clone, PartialEq, Debug)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}
impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}
impl std::error::Error for ParseError {}
type R<T> = Result<T, ParseError>;

/// Parse a whole text layer.
pub fn parse_usda(src: &[u8]) -> R<LayerData> {
    let mut p = Parser::new(src);
    p.layer()?;
    Ok(p.data)
}

/// Parse one value of a named type, such as `("float3[]", "[(1, 2, 3)]")`.
pub fn parse_value(type_name: &str, text: &str) -> R<Value> {
    let mut p = Parser::new(text.as_bytes());
    let ty = schema::find_type(type_name).ok_or_else(|| p.err(format!("unknown type '{type_name}'")))?;
    let v = p.typed_value(ty)?;
    if p.i != p.s.len() {
        return Err(p.err("unexpected text after value"));
    }
    Ok(v)
}

#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "add", "AnimationBlock", "append", "bezier", "class", "config", "connect", "curve", "custom",
    "customData", "default", "def", "delete", "dictionary", "displayUnit", "doc", "held",
    "hermite", "inherits", "kind", "linear", "loop", "nameChildren", "None", "none", "offset",
    "oscillate", "over", "payload", "permission", "post", "pre", "prefixSubstitutions", "prepend",
    "properties", "references", "relocates", "rel", "reorder", "rootPrims", "repeat", "reset",
    "scale", "sloped", "subLayers", "suffixSubstitutions", "specializes", "spline",
    "symmetryArguments", "symmetryFunction", "timeSamples", "uniform", "variantSet",
    "variantSets", "variants", "varying",
];

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    data: LayerData,
}

/// A number, identifier, string or asset path before it is given a type.
#[derive(Clone, Debug)]
enum Atom {
    UInt(u64),
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    Asset(String),
}

impl Atom {
    fn recorded(&self) -> String {
        match self {
            Atom::UInt(v) => v.to_string(),
            Atom::Int(v) => v.to_string(),
            Atom::Float(v) => fmt_f64(*v),
            Atom::Str(s) => quote(s),
            Atom::Ident(s) => s.clone(),
            Atom::Asset(s) => quote_asset(s),
        }
    }
    fn to_f64(&self) -> Option<f64> {
        Some(match self {
            Atom::UInt(v) => *v as f64,
            Atom::Int(v) => *v as f64,
            Atom::Float(v) => *v,
            Atom::Str(s) | Atom::Ident(s) => match s.as_str() {
                "inf" => f64::INFINITY,
                "-inf" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                _ => return None,
            },
            Atom::Asset(_) => return None,
        })
    }
    fn to_int<T: TryFrom<i128>>(&self) -> Option<T> {
        let v: i128 = match self {
            Atom::UInt(v) => *v as i128,
            Atom::Int(v) => *v as i128,
            Atom::Float(v) if v.is_finite() && v.abs() < 1e30 => *v as i128,
            _ => return None,
        };
        T::try_from(v).ok()
    }
}

/// Element types that can be read from text.
trait Read: Sized {
    fn read(p: &mut Parser) -> R<Self>;
}
macro_rules! read_atom {
    ($($t:ty, $name:literal, |$a:ident| $e:expr);* $(;)?) => {$(
        impl Read for $t {
            fn read(p: &mut Parser) -> R<Self> {
                let at = p.i;
                let $a = p.atom()?;
                match $e {
                    Some(v) => Ok(v),
                    None => {
                        p.i = at;
                        Err(p.err(format!("failed to read a value of type {}", $name)))
                    }
                }
            }
        }
    )*};
}
read_atom! {
    bool, "bool", |a| match &a {
        Atom::Str(s) | Atom::Ident(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(true),
            "false" | "no" | "0" => Some(false),
            _ => None,
        },
        a => a.to_f64().map(|v| v != 0.0),
    };
    u8, "uchar", |a| a.to_int();
    u32, "uint", |a| a.to_int();
    i64, "int64", |a| a.to_int();
    u64, "uint64", |a| a.to_int();
    Half, "half", |a| a.to_f64().map(Half::from_f64);
    TimeCode, "timecode", |a| a.to_f64().map(TimeCode);
    Duration, "duration", |a| a.to_f64().map(Duration);
    String, "string", |a| match a { Atom::Str(s) => Some(s), _ => None };
    Token, "token", |a| match a { Atom::Str(s) => Some(Token::from(s)), _ => None };
    PathExpression, "pathExpression", |a| match a {
        Atom::Str(s) => pathexpr::normalize(&s).map(PathExpression),
        _ => None,
    };
    AssetPath, "asset", |a| match a {
        Atom::Str(s) | Atom::Asset(s) => Some(AssetPath::new(s)),
        _ => None,
    };
}
macro_rules! read_number {
    ($($t:ty, $name:literal, |$q:ident| $quick:expr, |$a:ident| $e:expr);* $(;)?) => {$(
        impl Read for $t {
            fn read(p: &mut Parser) -> R<Self> {
                if let Some(($q, end)) = p.plain_number() {
                    if let Some(v) = $quick {
                        p.i = end;
                        return Ok(v);
                    }
                }
                let at = p.i;
                let $a = p.atom()?;
                $e.ok_or_else(|| {
                    p.i = at;
                    p.err(format!("failed to read a value of type {}", $name))
                })
            }
        }
    )*};
}
read_number! {
    i32, "int", |q| (q.trunc() == q && q.abs() < 2e9).then_some(q as i32), |a| a.to_int();
    f32, "float", |q| Some(q as f32), |a| a.to_f64().map(|v| v as f32);
    f64, "double", |q| Some(q), |a| a.to_f64();
}
impl<T: Read + Copy + Default, const N: usize> Read for [T; N] {
    fn read(p: &mut Parser) -> R<Self> {
        let mut out = [T::default(); N];
        let mut n = 0;
        p.expect(b'(', "a tuple value starting with (")?;
        p.multi();
        loop {
            if n == N {
                return Err(p.err(format!("too many tuple elements, expected {N}")));
            }
            out[n] = T::read(p)?;
            n += 1;
            if !p.comma() {
                break;
            }
            if p.peek() == Some(b')') {
                break;
            }
        }
        p.multi();
        p.expect(b')', "Expected )")?;
        if n != N {
            return Err(p.err(format!("too few tuple elements, expected {N} but found {n}")));
        }
        Ok(out)
    }
}
impl<T: Read + Copy + Default> Read for Quat<T> {
    fn read(p: &mut Parser) -> R<Self> {
        let [r, i, j, k] = <[T; 4]>::read(p)?;
        Ok(Quat::new(r, i, j, k))
    }
}
impl Read for Mat4d {
    fn read(p: &mut Parser) -> R<Self> {
        Ok(Mat4d(Read::read(p)?))
    }
}

impl<'a> Parser<'a> {
    fn new(s: &'a [u8]) -> Self {
        Parser { s, i: 0, data: LayerData::default() }
    }

    // --- lexical helpers ---

    fn err(&self, m: impl Into<String>) -> ParseError {
        let upto = &self.s[..self.i.min(self.s.len())];
        ParseError { line: 1 + upto.iter().filter(|b| **b == b'\n').count(), message: m.into() }
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn at(&self, t: &str) -> bool {
        self.s[self.i..].starts_with(t.as_bytes())
    }
    fn eat(&mut self, b: u8) -> bool {
        let ok = self.peek() == Some(b);
        self.i += ok as usize;
        ok
    }
    fn expect(&mut self, b: u8, what: &str) -> R<()> {
        if self.eat(b) { Ok(()) } else { Err(self.err(what)) }
    }
    fn char_at(&self, i: usize) -> Option<char> {
        let b = *self.s.get(i)?;
        if b < 0x80 {
            return Some(b as char);
        }
        let end = (i + 4).min(self.s.len());
        (i + 2..=end).find_map(|e| std::str::from_utf8(&self.s[i..e]).ok()?.chars().next())
    }

    fn block_comment(&mut self) -> bool {
        if self.peek() != Some(b'/') || !self.at("/*") {
            return false;
        }
        match self.s[self.i + 2..].windows(2).position(|w| w == b"*/") {
            Some(n) => {
                self.i += n + 4;
                true
            }
            None => false,
        }
    }
    fn line_comment(&mut self) -> bool {
        if self.peek() != Some(b'#') && !self.at("//") {
            return false;
        }
        while !matches!(self.peek(), None | Some(b'\r' | b'\n')) {
            self.i += 1;
        }
        true
    }
    /// Spaces and block comments.
    fn inline(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) || self.block_comment() {
            if matches!(self.peek(), Some(b' ' | b'\t')) {
                self.i += 1;
            }
        }
    }
    /// Anything ignorable that stays on one line.
    fn single(&mut self) {
        loop {
            self.inline();
            if !self.line_comment() {
                return;
            }
        }
    }
    /// Anything ignorable, including newlines.
    fn multi(&mut self) {
        // Usually there is one space, or nothing.
        self.i += (self.peek() == Some(b' ')) as usize;
        if !matches!(self.peek(), Some(b'#' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) {
            return;
        }
        loop {
            self.single();
            if !matches!(self.peek(), Some(b'\r' | b'\n')) {
                return;
            }
            self.i += 1;
        }
    }
    /// At least one space between tokens.
    fn sep(&mut self) -> R<()> {
        let b = self.i;
        self.inline();
        let spaced = {
            let t = &self.s[b..self.i];
            !t.is_empty() && (t[0] != b'/' || t[t.len() - 1] != b'/' || t.contains(&b' '))
        };
        if spaced { Ok(()) } else { Err(self.err("Expected spaces")) }
    }
    fn assign(&mut self) -> R<()> {
        self.inline();
        self.expect(b'=', "Expected =")?;
        self.inline();
        Ok(())
    }
    /// A list separator: the comma must be on the same line as the item.
    fn comma(&mut self) -> bool {
        let b = self.i;
        if self.peek() != Some(b',') {
            self.inline();
        }
        if self.eat(b',') {
            self.multi();
            true
        } else {
            self.i = b;
            false
        }
    }
    /// A statement separator between items of a block.
    fn statement(&mut self) -> bool {
        let b = self.i;
        self.single();
        if matches!(self.peek(), Some(b';' | b'\r' | b'\n')) {
            self.i += 1;
            self.multi();
            true
        } else {
            self.i = b;
            false
        }
    }

    fn ident_end(&self) -> usize {
        let mut i = self.i;
        if let Some(c) = self.char_at(i).filter(|&c| is_ident_start(c)) {
            i += c.len_utf8();
            while let Some(c) = self.char_at(i).filter(|&c| is_ident_continue(c)) {
                i += c.len_utf8();
            }
        }
        i
    }
    fn text(&self, a: usize, b: usize) -> &'a str {
        std::str::from_utf8(&self.s[a..b]).unwrap_or("")
    }
    fn word(&self) -> &'a str {
        self.text(self.i, self.ident_end())
    }
    fn kw(&mut self, k: &str) -> bool {
        let ok = self.word() == k;
        if ok {
            self.i += k.len();
        }
        ok
    }
    fn base_ident(&mut self) -> R<&'a str> {
        let w = self.word();
        if w.is_empty() {
            return Err(self.err("Expected identifier"));
        }
        self.i += w.len();
        Ok(w)
    }
    /// An identifier that is not a keyword, with optional `::` parts.
    fn ident(&mut self) -> R<&'a str> {
        let b = self.i;
        loop {
            let w = self.word();
            if w.is_empty() || KEYWORDS.contains(&w) {
                return Err(self.err("Expected identifier"));
            }
            self.i += w.len();
            if !self.at("::") {
                return Ok(self.text(b, self.i));
            }
            self.i += 2;
        }
    }
    fn namespaced(&mut self) -> R<&'a str> {
        let b = self.i;
        self.base_ident()?;
        while self.peek() == Some(b':') {
            self.i += 1;
            self.base_ident()?;
        }
        Ok(self.text(b, self.i))
    }
    /// `identifier` or `identifier[]`.
    fn type_name(&mut self) -> R<String> {
        let n = self.ident()?.to_string();
        let b = self.i;
        self.inline();
        if self.eat(b'[') {
            self.inline();
            self.expect(b']', "Expected ]")?;
            return Ok(n + "[]");
        }
        self.i = b;
        Ok(n)
    }

    // --- atoms ---

    /// Read a short decimal number, by far the most common thing in a large
    /// file, and say where it ends. `None` leaves anything harder to
    /// [`Parser::number`].
    fn plain_number(&self) -> Option<(f64, usize)> {
        const TENS: [f64; 19] =
            [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18];
        let rest = &self.s[self.i..];
        let neg = rest.first() == Some(&b'-');
        let start = neg as usize;
        let mut n = 0u64;
        let mut point = None;
        let mut end = rest.len();
        for (i, &b) in rest.iter().enumerate().skip(start) {
            let digit = b.wrapping_sub(b'0');
            if digit < 10 {
                n = n.wrapping_mul(10).wrapping_add(digit as u64);
            } else if b == b'.' && point.is_none() && i > start {
                point = Some(i);
            } else if matches!(b, b'.' | b'e' | b'E') {
                return None;
            } else {
                end = i;
                break;
            }
        }
        let decimals = point.map_or(0, |p| end - p - 1);
        let digits = end - start.min(end) - point.is_some() as usize;
        // Both parts are exact below 2^53, so the division rounds once and
        // gives the nearest double, as full parsing would.
        if digits == 0 || digits > 18 || n > 1 << 53 {
            return None;
        }
        let v = n as f64 / TENS[decimals];
        Some((if neg { -v } else { v }, self.i + end))
    }

    fn number(&mut self) -> Option<Atom> {
        let b = self.i;
        let mut i = b;
        let s = self.s;
        let digits = |mut i: usize| {
            while s.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        let special = |i: usize, w: &str| {
            s[i..].starts_with(w.as_bytes())
                && !s.get(i + 3).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        };
        if special(i, "nan") {
            self.i = i + 3;
            return Some(Atom::Float(f64::NAN));
        }
        let neg = s.get(i) == Some(&b'-');
        i += neg as usize;
        if special(i, "inf") {
            self.i = i + 3;
            return Some(Atom::Float(if neg { f64::NEG_INFINITY } else { f64::INFINITY }));
        }
        let mut e = digits(i);
        let mut real = false;
        if e > i {
            if s.get(e) == Some(&b'.') {
                real = true;
                e = digits(e + 1);
            }
        } else if s.get(i) == Some(&b'.') && s.get(i + 1).is_some_and(u8::is_ascii_digit) {
            real = true;
            e = digits(i + 1);
        } else {
            return None;
        }
        if matches!(s.get(e), Some(b'e' | b'E')) {
            let j = e + 1 + matches!(s.get(e + 1), Some(b'+' | b'-')) as usize;
            let k = digits(j);
            if k > j {
                real = true;
                e = k;
            }
        }
        let t = self.text(b, e);
        self.i = e;
        if !real {
            if t == "-0" {
                return Some(Atom::Float(-0.0));
            }
            if neg {
                if let Ok(v) = t.parse() {
                    return Some(Atom::Int(v));
                }
            } else if let Ok(v) = t.parse() {
                return Some(Atom::UInt(v));
            }
        }
        t.parse().ok().map(Atom::Float)
    }
    fn f64(&mut self) -> R<f64> {
        self.number().and_then(|a| a.to_f64()).ok_or_else(|| self.err("Expected number [0-9]"))
    }

    fn string(&mut self) -> R<String> {
        let q = match self.peek() {
            Some(q @ (b'"' | b'\'')) => q,
            _ => return Err(self.err("Expected string")),
        };
        let start = self.i;
        let triple = self.s[self.i..].starts_with(&[q, q, q]);
        let n = if triple { 3 } else { 1 };
        self.i += n;
        let b = self.i;
        loop {
            match self.peek() {
                None => break,
                Some(b'\\') => self.i += if self.s.get(self.i + 1).is_some_and(|c| *c == b'\\' || *c == q) { 2 } else { 1 },
                Some(b'\r' | b'\n') if !triple => break,
                Some(c) if c == q && (!triple || self.s[self.i..].starts_with(&[q, q, q])) => {
                    let body = &self.s[b..self.i];
                    self.i += n;
                    return Ok(unescape(body));
                }
                _ => self.i += 1,
            }
        }
        self.i = start;
        Err(self.err("Unterminated string"))
    }

    fn asset(&mut self) -> R<String> {
        let start = self.i;
        if !self.eat(b'@') {
            return Err(self.err("Expected @"));
        }
        if self.at("@@") {
            self.i += 2;
            let b = self.i;
            while !matches!(self.peek(), None | Some(b'\r' | b'\n')) {
                if self.at("\\@@@") {
                    self.i += 4;
                } else if self.at("@@@") {
                    // Up to two extra @s belong to the path itself.
                    self.i += 3;
                    let _ = self.eat(b'@') && self.eat(b'@');
                    let e = self.i - 3;
                    return Ok(bytes_to_string(&self.s[b..e]).replace("\\@@@", "@@@"));
                } else {
                    self.i += 1;
                }
            }
        } else {
            let b = self.i;
            while !matches!(self.peek(), None | Some(b'\r' | b'\n')) {
                if self.eat(b'@') {
                    return Ok(bytes_to_string(&self.s[b..self.i - 1]));
                }
                self.i += 1;
            }
        }
        self.i = start;
        Err(self.err("Unterminated asset path"))
    }

    /// `<path>`. Empty brackets give the empty path.
    fn path_ref(&mut self) -> R<Path> {
        self.expect(b'<', "Expected <")?;
        let b = self.i;
        while !matches!(self.peek(), None | Some(b'>' | b'\r' | b'\n')) {
            self.i += 1;
        }
        let t = self.text(b, self.i);
        let p = if t.is_empty() { Some(Path::EMPTY) } else { Path::parse(t) };
        let p = p.ok_or_else(|| self.err(format!("Expected Path, found '{t}'")))?;
        self.expect(b'>', "Expected >")?;
        Ok(p)
    }

    fn atom(&mut self) -> R<Atom> {
        if let Some(n) = self.number() {
            return Ok(n);
        }
        match self.peek() {
            Some(b'"' | b'\'') => self.string().map(Atom::Str),
            Some(b'@') => self.asset().map(Atom::Asset),
            _ => match self.ident() {
                Ok(s) => Ok(Atom::Ident(s.into())),
                Err(_) => Err(self.err("Expected number, identifier, string, asset ref, or tuple")),
            },
        }
    }

    // --- values ---

    fn typed_value(&mut self, ty: ValueType) -> R<Value> {
        let is_list = self.peek() == Some(b'[');
        if is_list && !ty.array {
            return Err(self.err("Type name missing [] for shaped value."));
        }
        if !is_list && ty.array {
            return Err(self.err("Type name has [] for non-shaped value."));
        }
        macro_rules! read {
            ($(($v:ident, $a:ident, $t:ty, $id:literal, $n:literal, [$($d:literal),*])),* $(,)?) => {
                match ty.kind {
                    $(Kind::$v if ty.array => {
                        let mut v: Vec<$t> = Vec::new();
                        self.list(&mut v)?;
                        Ok(Value::$a(Arc::new(v)))
                    }
                    Kind::$v => <$t>::read(self).map(Value::$v),)*
                    _ => Err(self.err(format!("cannot read a value of type {:?}", ty.kind))),
                }
            };
        }
        crate::with_elem_types!(read)
    }

    /// Read a list, flattening nested ones, and return its shape. Nested
    /// lists must be rectangular.
    fn list<T: Read>(&mut self, out: &mut Vec<T>) -> R<Vec<usize>> {
        self.expect(b'[', "Expected [")?;
        self.inline();
        if self.eat(b']') {
            return Ok(vec![0]);
        }
        self.multi();
        let mut count = 0;
        let mut inner: Option<Vec<usize>> = None;
        loop {
            let shape = if self.peek() == Some(b'[') {
                let s = self.list(out)?;
                if s.contains(&0) {
                    return Err(self.err("Empty list inside a list"));
                }
                s
            } else {
                out.push(T::read(self)?);
                vec![]
            };
            if inner.as_ref().is_some_and(|i| *i != shape) {
                return Err(self.err("Non-square shaped value"));
            }
            inner = Some(shape);
            count += 1;
            if !self.comma() || self.peek() == Some(b']') {
                break;
            }
        }
        self.multi();
        self.expect(b']', "Expected ]")?;
        let mut shape = inner.unwrap_or_default();
        shape.insert(0, count);
        Ok(shape)
    }

    /// Consume any value and return normalized text, for data whose type is
    /// not known.
    fn recorded(&mut self) -> R<String> {
        let (open, close) = match self.peek() {
            Some(b'[') => (b'[', b']'),
            Some(b'(') => (b'(', b')'),
            Some(b'<') => return self.path_ref().map(|p| format!("<{p}>")),
            _ => return self.atom().map(|a| a.recorded()),
        };
        self.i += 1;
        let mut items = vec![];
        self.multi();
        while self.peek() != Some(close) {
            items.push(self.recorded()?);
            if !self.comma() {
                break;
            }
        }
        self.multi();
        self.expect(close, "Expected closing bracket")?;
        Ok(format!("{}{}{}", open as char, items.join(", "), close as char))
    }

    fn dictionary(&mut self) -> R<Dict> {
        self.expect(b'{', "Expected dictionary")?;
        let mut d = Dict::new();
        self.multi();
        while self.peek() != Some(b'}') {
            let nested = self.kw("dictionary");
            let ty = if nested { None } else {
                let n = self.type_name()?;
                Some(schema::find_type(&n).ok_or_else(|| {
                    self.err(format!("Unrecognized value typename '{n}' for dictionary"))
                })?)
            };
            self.sep()?;
            let key = match self.peek() {
                Some(b'"' | b'\'') => self.string()?,
                _ => self.base_ident()?.to_string(),
            };
            self.assign()?;
            let v = match ty {
                None => Value::Dictionary(self.dictionary()?),
                Some(t) => self.typed_value(t)?,
            };
            d.insert(key, v);
            if !self.statement() {
                break;
            }
        }
        self.multi();
        self.expect(b'}', "Expected }")?;
        Ok(d)
    }

    fn array_edit(&mut self, ty: ValueType) -> R<Value> {
        if !ty.array {
            return Err(self.err("Array edit specified for non-array type"));
        }
        let elem = ValueType { kind: ty.kind, array: false };
        let mut e = ArrayEdit::new(ty.kind).ok_or_else(|| self.err("Unsupported array edit"))?;
        self.inline();
        self.expect(b'[', "Expected [")?;
        self.multi();
        while self.peek() != Some(b']') {
            let op = self.base_ident()?;
            self.inline();
            let mut size = 0;
            // The operand: a literal, an index, or a size with optional fill.
            let mut literal = None;
            match op {
                "minsize" | "resize" | "maxsize" => {
                    size = self.integer()?;
                    self.inline();
                    if op != "maxsize" && self.kw("fill") {
                        self.inline();
                        literal = Some(self.typed_value(elem)?);
                    }
                }
                _ if self.peek() == Some(b'[') => size = self.index()?,
                "erase" => return Err(self.err("Expected [")),
                _ => literal = Some(self.typed_value(elem)?),
            }
            let lit = match literal {
                Some(v) => Some(e.literal(v).ok_or_else(|| self.err("Bad literal"))?),
                None => None,
            };
            self.inline();
            let mut dest = |word: &str| -> R<i64> {
                if !self.kw(word) {
                    return Err(self.err(format!("Expected {word}")));
                }
                self.inline();
                self.index()
            };
            let ins = |at| lit.map_or(Edit::InsertRef(size, at), |l| Edit::Insert(l, at));
            e.edits.push(match op {
                "prepend" => ins(0),
                "append" => ins(END),
                "insert" => ins(dest("at")?),
                "write" => {
                    let d = dest("to")?;
                    lit.map_or(Edit::WriteRef(size, d), |l| Edit::Write(l, d))
                }
                "erase" => Edit::Erase(size),
                "minsize" => lit.map_or(Edit::MinSize(size), |l| Edit::MinSizeFill(size, l)),
                "resize" => lit.map_or(Edit::Resize(size), |l| Edit::ResizeFill(size, l)),
                "maxsize" => Edit::MaxSize(size),
                _ => return Err(self.err(format!("Unknown array edit '{op}'"))),
            });
            if !self.statement() {
                break;
            }
        }
        self.multi();
        self.expect(b']', "Expected ]")?;
        Ok(Value::ArrayEdit(Arc::new(e)))
    }
    fn integer(&mut self) -> R<i64> {
        self.number().and_then(|a| a.to_int()).ok_or_else(|| self.err("Expected integer"))
    }
    fn index(&mut self) -> R<i64> {
        self.expect(b'[', "Expected [")?;
        self.inline();
        let v = self.integer()?;
        self.inline();
        self.expect(b']', "Expected ]")?;
        Ok(v)
    }

    // --- metadata ---

    /// Run `item` for each statement of a parenthesized block, if one starts
    /// here.
    fn metadata(&mut self, mut item: impl FnMut(&mut Self) -> R<()>) -> R<()> {
        self.expect(b'(', "Expected (")?;
        self.multi();
        while self.peek() != Some(b')') {
            item(self)?;
            if !self.statement() {
                break;
            }
        }
        self.multi();
        self.expect(b')', "Expected )")
    }

    fn list_op_keyword(&mut self) -> Option<ListOpKind> {
        let k = match self.word() {
            "add" => ListOpKind::Added,
            "delete" => ListOpKind::Deleted,
            "append" => ListOpKind::Appended,
            "prepend" => ListOpKind::Prepended,
            "reorder" => ListOpKind::Ordered,
            _ => return None,
        };
        self.i = self.ident_end();
        Some(k)
    }

    /// Statements accepted by every kind of spec. Returns false, consuming
    /// nothing, when the statement needs special handling.
    fn shared_metadata(&mut self, path: &Path, spec: SpecType) -> R<bool> {
        if matches!(self.peek(), Some(b'"' | b'\'')) {
            let s = self.string()?;
            self.data.set(path, COMMENT, Value::String(s));
            return Ok(true);
        }
        let start = self.i;
        match self.word() {
            "doc" => {
                self.i += 3;
                self.assign()?;
                let s = self.string()?;
                self.data.set(path, DOCUMENTATION, Value::String(s));
                return Ok(true);
            }
            "customData" | "symmetryArguments" if spec != SpecType::PseudoRoot => {
                let k = self.base_ident()?;
                self.assign()?;
                self.key_value(path, spec, k, ListOpKind::Explicit)?;
                return Ok(true);
            }
            "permission" if spec != SpecType::PseudoRoot => {
                self.i += "permission".len();
                self.assign()?;
                let p = match self.ident()? {
                    "public" => Permission::Public,
                    "private" => Permission::Private,
                    o => return Err(self.err(format!("'{o}' is not a valid permission constant"))),
                };
                self.data.set(path, PERMISSION, Value::Permission(p));
                return Ok(true);
            }
            "symmetryFunction" if spec != SpecType::PseudoRoot => {
                self.i += "symmetryFunction".len();
                self.assign()?;
                let f = self.ident().unwrap_or("");
                self.data.set(path, "symmetryFunction", Token::new(f));
                return Ok(true);
            }
            "displayUnit" if spec == SpecType::Attribute => {
                self.i += "displayUnit".len();
                self.assign()?;
                let u = self.ident()?;
                const UNITS: [&str; 12] =
                    ["mm", "cm", "dm", "m", "km", "in", "ft", "yd", "mi", "deg", "rad", "default"];
                if !UNITS.contains(&u) {
                    return Err(self.err(format!("'{u}' is not a valid display unit")));
                }
                self.data.set(path, "displayUnit", Token::new(u));
                return Ok(true);
            }
            w if !w.is_empty() && !KEYWORDS.contains(&w) => {
                let k = self.ident()?;
                self.assign()?;
                self.key_value(path, spec, k, ListOpKind::Explicit)?;
                return Ok(true);
            }
            _ => {}
        }
        if let Some(op) = self.list_op_keyword() {
            self.sep()?;
            let w = self.word();
            if !w.is_empty() && !KEYWORDS.contains(&w) {
                let k = self.ident()?;
                self.assign()?;
                if !(self.word() == "None" || self.peek() == Some(b'[')) {
                    return Err(self.err("Expected None or ["));
                }
                self.key_value(path, spec, k, op)?;
                return Ok(true);
            }
        }
        self.i = start;
        Ok(false)
    }

    fn key_value(&mut self, path: &Path, spec: SpecType, key: &str, op: ListOpKind) -> R<()> {
        let bad = |p: &Self| Err(p.err(format!("invalid value for field \"{key}\"")));
        let Some(ty) = schema::metadata_type(spec, key) else {
            if schema::is_structural(spec, key) {
                return Err(self.err(format!("\"{key}\" is registered as a non-metadata field")));
            }
            return self.unregistered(path, key, op);
        };
        let none = self.kw("None");
        if self.peek() == Some(b'{') && !none {
            if ty != FieldType::Dict {
                return bad(self);
            }
            let d = self.dictionary()?;
            self.data.set(path, key, d);
            return Ok(());
        }
        match ty {
            FieldType::List(kind) => {
                let v = if none { Value::empty_array(kind) } else {
                    Some(self.typed_value(ValueType { kind, array: true })?)
                };
                macro_rules! edit {
                    ($($a:ident => $l:ident),*) => {
                        match v {
                            $(Some(Value::$a(items)) => {
                                let mut l = match self.data.field(path, key) {
                                    Some(Value::$l(l)) => l.clone(),
                                    _ => ListOp::default(),
                                };
                                if !has_duplicates(&items) {
                                    l.set(op, items.to_vec());
                                    self.data.set(path, key, Value::$l(l));
                                }
                            })*
                            _ => return bad(self),
                        }
                    };
                }
                edit!(TokenArray => TokenListOp, StringArray => StringListOp, IntArray => IntListOp,
                      Int64Array => Int64ListOp, UIntArray => UIntListOp, UInt64Array => UInt64ListOp);
                Ok(())
            }
            _ if none || op != ListOpKind::Explicit => bad(self),
            FieldType::Scalar(kind) => {
                let v = self.typed_value(ValueType { kind, array: false })?;
                self.data.set(path, key, v);
                Ok(())
            }
            FieldType::Array(kind) => {
                let v = self.typed_value(ValueType { kind, array: true })?;
                self.data.set(path, key, v);
                Ok(())
            }
            FieldType::TypeName => {
                let v = self.typed_value(ValueType { kind: Kind::Token, array: false })?;
                self.data.set(path, key, v);
                Ok(())
            }
            FieldType::Dict | FieldType::Permission | FieldType::Payload => bad(self),
        }
    }

    fn unregistered(&mut self, path: &Path, key: &str, op: ListOpKind) -> R<()> {
        if self.peek() == Some(b'{') {
            let d = self.dictionary()?;
            self.data.set(path, key, Value::Unregistered(Unregistered::Dict(d)));
            return Ok(());
        }
        let text = if self.kw("None") { "None".to_string() } else { self.recorded()? };
        if op == ListOpKind::Explicit {
            self.data.set(path, key, Value::Unregistered(Unregistered::Text(text)));
            return Ok(());
        }
        let mut l = match self.data.field(path, key) {
            None => ListOp::default(),
            Some(Value::Unregistered(Unregistered::List(l))) => l.clone(),
            _ => return Ok(()),
        };
        let items = if text == "None" { vec![] } else {
            let t = text.strip_prefix('[').unwrap_or(&text);
            vec![UnregisteredText(t.strip_suffix(']').unwrap_or(t).to_string())]
        };
        l.set(op, items);
        self.data.set(path, key, Value::Unregistered(Unregistered::List(l)));
        Ok(())
    }

    /// `None`, one item, or a bracketed list of items.
    fn items<T>(&mut self, mut item: impl FnMut(&mut Self) -> R<T>) -> R<Vec<T>> {
        if self.kw("None") {
            return Ok(vec![]);
        }
        if !self.eat(b'[') {
            return Ok(vec![item(self)?]);
        }
        let mut v = vec![];
        self.multi();
        while self.peek() != Some(b']') {
            v.push(item(self)?);
            if !self.comma() {
                break;
            }
        }
        self.multi();
        self.expect(b']', "Expected ]")?;
        Ok(v)
    }

    fn set_list<T: Clone + Eq + std::hash::Hash>(
        &mut self,
        path: &Path,
        field: &str,
        op: ListOpKind,
        items: Vec<T>,
        get: impl Fn(&Value) -> Option<&ListOp<T>>,
        put: impl Fn(ListOp<T>) -> Value,
    ) -> R<()> {
        if items.is_empty() && op != ListOpKind::Explicit {
            return Err(self.err(format!(
                "Setting {field} to None (or an empty list) is only allowed when setting explicit items"
            )));
        }
        if has_duplicates(&items) {
            return Err(self.err(format!("Duplicate items exist for field '{field}' at '{path}'")));
        }
        let mut l = self.data.field(path, field).and_then(&get).cloned().unwrap_or_default();
        l.set(op, items);
        self.data.set(path, field, put(l));
        Ok(())
    }
    fn set_paths(&mut self, path: &Path, field: &str, op: ListOpKind, v: Vec<Path>) -> R<()> {
        fn pick(v: &Value) -> Option<&ListOp<Path>> {
            if let Value::PathListOp(l) = v { Some(l) } else { None }
        }
        self.set_list(path, field, op, v, pick, Value::PathListOp)
    }

    /// Asset path, optional prim path and optional `(...)` parameters.
    fn arc_item(&mut self, custom: bool) -> R<Reference> {
        let mut r = Reference::default();
        if self.peek() == Some(b'<') {
            r.prim_path = self.path_ref()?;
        } else {
            r.asset = self.asset()?;
            if r.asset.is_empty() {
                return Err(self.err(
                    "Reference / payload asset path must not be empty. If this is intended to be \
                     an internal reference, remove the '@' delimiters.",
                ));
            }
            self.inline();
            if self.peek() == Some(b'<') {
                r.prim_path = self.path_ref()?;
            }
        }
        let b = self.i;
        self.inline();
        if self.peek() == Some(b'(') {
            self.metadata(|p| {
                if custom && p.kw("customData") {
                    p.assign()?;
                    r.custom_data = p.dictionary()?;
                    return Ok(());
                }
                p.time_offset(&mut r.offset)
            })?;
        } else {
            self.i = b;
        }
        let pp = &r.prim_path;
        if pp.has_variant_selection() {
            return Err(self.err("Reference and payload paths cannot contain variant selections"));
        }
        if !pp.is_empty() && !(pp.is_absolute() && pp.is_prim()) {
            return Err(self.err(format!("Prim path <{pp}> must be either empty or an absolute prim path")));
        }
        Ok(r)
    }
    fn time_offset(&mut self, o: &mut LayerOffset) -> R<()> {
        let is_offset = self.kw("offset");
        if !is_offset && !self.kw("scale") {
            return Err(self.err("Expected offset or scale"));
        }
        self.assign()?;
        let v = self.f64()?;
        if is_offset {
            o.offset = v;
        } else {
            o.scale = v;
        }
        Ok(())
    }

    fn prim_metadata_item(&mut self, path: &Path) -> R<()> {
        if self.shared_metadata(path, SpecType::Prim)? {
            return Ok(());
        }
        let op = self.list_op_keyword();
        if op.is_some() {
            self.sep()?;
        }
        let list = op.unwrap_or(ListOpKind::Explicit);
        let w = self.word();
        self.i += w.len();
        match w {
            "references" => {
                self.assign()?;
                let v = self.items(|p| p.arc_item(true))?;
                fn pick(v: &Value) -> Option<&ListOp<Reference>> {
                    if let Value::ReferenceListOp(l) = v { Some(l) } else { None }
                }
                self.set_list(path, REFERENCES, list, v, pick, Value::ReferenceListOp)
            }
            "payload" => {
                self.assign()?;
                let v = self.items(|p| p.arc_item(false))?;
                let v = v
                    .into_iter()
                    .map(|r| Payload { asset: r.asset, prim_path: r.prim_path, offset: r.offset })
                    .collect();
                fn pick(v: &Value) -> Option<&ListOp<Payload>> {
                    if let Value::PayloadListOp(l) = v { Some(l) } else { None }
                }
                self.set_list(path, PAYLOAD, list, v, pick, Value::PayloadListOp)
            }
            "inherits" | "specializes" => {
                self.assign()?;
                let anchor = path.prim_path();
                let v = self.items(|p| Ok(p.path_ref()?.make_absolute(&anchor)))?;
                for p in &v {
                    if p.has_variant_selection() || !p.is_absolute() || !p.is_prim() {
                        return Err(self.err(format!("{w} paths must be absolute prim paths, not <{p}>")));
                    }
                }
                self.set_paths(path, if w == "inherits" { INHERITS } else { SPECIALIZES }, list, v)
            }
            "variantSets" => {
                self.assign()?;
                let v = self.name_list()?;
                for n in &v {
                    if !Path::is_valid_variant_identifier(n) || n.is_empty() {
                        return Err(self.err(format!("\"{n}\" is not a valid variant set name")));
                    }
                }
                fn pick(v: &Value) -> Option<&ListOp<String>> {
                    if let Value::StringListOp(l) = v { Some(l) } else { None }
                }
                self.set_list(path, VARIANT_SET_NAMES, list, v, pick, Value::StringListOp)
            }
            "variants" if op.is_none() => {
                self.assign()?;
                let d = self.dictionary()?;
                let mut sel = match self.data.field(path, VARIANT_SELECTION) {
                    Some(Value::VariantSelections(s)) => s.clone(),
                    _ => Default::default(),
                };
                for (k, v) in d {
                    let Value::String(s) = v else {
                        return Err(self.err("variant name must be a string"));
                    };
                    // A backquoted expression is also allowed here.
                    if !Path::is_valid_variant_identifier(&s) && !s.starts_with('`') {
                        return Err(self.err(format!("\"{s}\" is not a valid variant name")));
                    }
                    sel.insert(k, s);
                }
                self.data.set(path, VARIANT_SELECTION, Value::VariantSelections(sel));
                Ok(())
            }
            "kind" if op.is_none() => {
                self.assign()?;
                let s = self.string()?;
                self.data.set(path, "kind", Token::from(s));
                Ok(())
            }
            "prefixSubstitutions" | "suffixSubstitutions" if op.is_none() => {
                self.assign()?;
                self.expect(b'{', "Expected {")?;
                let mut d = Dict::new();
                self.multi();
                while self.peek() != Some(b'}') {
                    let k = self.string()?;
                    self.inline();
                    self.expect(b':', "Expected string : string")?;
                    self.inline();
                    d.insert(k, Value::String(self.string()?));
                    if !self.comma() {
                        break;
                    }
                }
                self.multi();
                self.expect(b'}', "Expected }")?;
                self.data.set(path, w, d);
                Ok(())
            }
            _ => {
                self.i -= w.len();
                Err(self.err("Expected prim metadata"))
            }
        }
    }

    fn name_list(&mut self) -> R<Vec<String>> {
        if self.peek() != Some(b'[') {
            return Ok(vec![self.string()?]);
        }
        let v = self.items(|p| p.string())?;
        if v.is_empty() {
            return Err(self.err("Expected list of strings separated by ,"));
        }
        Ok(v)
    }

    // --- specs ---

    fn layer(&mut self) -> R<()> {
        let end = self.s.iter().position(|b| *b == b'\n').unwrap_or(self.s.len());
        let head = String::from_utf8_lossy(&self.s[..end]);
        let head = head.trim_end();
        let version = head
            .strip_prefix("#usda ")
            .or_else(|| head.strip_prefix("#sdf 1.4.32").map(|_| "1.0"))
            .ok_or_else(|| self.err(format!("Invalid layer header '{head}' does not start with '#usda '")))?;
        let version = version.split_whitespace().next().unwrap_or("");
        let minor = version
            .strip_prefix("1.")
            .and_then(|m| m.split('.').next())
            .and_then(|m| m.parse::<u8>().ok());
        if !minor.is_some_and(|m| m <= MAX_VERSION) {
            return Err(self.err(format!("Unsupported usda version '{version}'")));
        }
        self.i = (end + 1).min(self.s.len());
        self.multi();
        let root = Path::root();
        if self.peek() == Some(b'(') {
            self.metadata(|p| p.layer_metadata_item(&root))?;
        }
        let mut children = vec![];
        loop {
            self.multi();
            if self.i >= self.s.len() {
                break;
            }
            if self.kw("reorder") {
                self.sep()?;
                if !self.kw("rootPrims") {
                    return Err(self.err("Expected rootPrims"));
                }
                self.assign()?;
                let v = self.name_list()?.into_iter().map(Token::from).collect();
                self.data.set(&root, PRIM_ORDER, Value::TokenVector(v));
                self.end_of_line(true)?;
            } else {
                self.prim(&root, &mut children)?;
                self.end_of_line(false)?;
            }
        }
        self.data.set(&root, PRIM_CHILDREN, Value::TokenVector(children));
        Ok(())
    }

    fn end_of_line(&mut self, semicolon: bool) -> R<()> {
        self.single();
        match self.peek() {
            None => Ok(()),
            Some(b'\r' | b'\n') => {
                self.i += 1;
                Ok(())
            }
            Some(b';') if semicolon => {
                self.i += 1;
                Ok(())
            }
            _ => Err(self.err("Expected end of line")),
        }
    }

    fn layer_metadata_item(&mut self, root: &Path) -> R<()> {
        if self.shared_metadata(root, SpecType::PseudoRoot)? {
            return Ok(());
        }
        match self.word() {
            "relocates" => {
                self.i += "relocates".len();
                self.assign()?;
                self.expect(b'{', "Expected {")?;
                let mut v: Relocates = vec![];
                self.multi();
                while self.peek() != Some(b'}') {
                    let a = self.path_ref()?.make_absolute(root);
                    self.inline();
                    self.expect(b':', "Expected :")?;
                    self.inline();
                    let b = self.path_ref()?.make_absolute(root);
                    let bad = |p: &Path| p.has_variant_selection() || !p.is_prim();
                    if bad(&a) || (!b.is_empty() && bad(&b)) {
                        return Err(self.err(format!("Relocate paths <{a}> and <{b}> must be prim paths")));
                    }
                    v.push((a, b));
                    if !self.comma() {
                        break;
                    }
                }
                self.multi();
                self.expect(b'}', "Expected }")?;
                self.data.set(root, RELOCATES, Value::Relocates(v));
                Ok(())
            }
            "subLayers" => {
                self.i += "subLayers".len();
                self.assign()?;
                if self.peek() != Some(b'[') {
                    return Err(self.err("Expected ["));
                }
                let v = self.items(|p| {
                    let a = p.asset()?;
                    let mut o = LayerOffset::default();
                    let b = p.i;
                    p.inline();
                    if p.peek() == Some(b'(') {
                        p.metadata(|p| p.time_offset(&mut o))?;
                    } else {
                        p.i = b;
                    }
                    Ok((a, o))
                })?;
                if !v.is_empty() {
                    let (a, o) = v.into_iter().unzip();
                    self.data.set(root, SUBLAYERS, Value::StringVector(a));
                    self.data.set(root, SUBLAYER_OFFSETS, Value::LayerOffsetVector(o));
                }
                Ok(())
            }
            _ => Err(self.err("Expected layer metadata")),
        }
    }

    fn prim(&mut self, parent: &Path, siblings: &mut Vec<Token>) -> R<()> {
        let spec = if self.kw("def") {
            Specifier::Def
        } else if self.kw("over") {
            Specifier::Over
        } else if self.kw("class") {
            Specifier::Class
        } else {
            return Err(self.err("Expected def, over or class"));
        };
        self.sep()?;
        let mut ty = String::new();
        if !matches!(self.peek(), Some(b'"' | b'\'')) {
            ty.push_str(self.ident()?);
            loop {
                let b = self.i;
                self.inline();
                if !self.eat(b'.') {
                    self.i = b;
                    break;
                }
                self.inline();
                ty.push('.');
                ty.push_str(self.ident()?);
            }
            self.sep()?;
        }
        let name = self.string()?;
        if !Path::is_valid_identifier(&name) {
            return Err(self.err(format!("'{name}' is not a valid prim name")));
        }
        let name = Token::from(name);
        let path = parent.child(&name);
        if self.data.has_spec(&path) {
            return Err(self.err(format!("Duplicate prim '{name}'")));
        }
        let mut s = Spec::new(SpecType::Prim);
        s.set(SPECIFIER, Value::Specifier(spec));
        if !ty.is_empty() {
            s.set(TYPE_NAME, Token::from(ty));
        }
        self.data.specs.insert(path.clone(), s);
        siblings.push(name);
        self.multi();
        if self.peek() == Some(b'(') {
            self.metadata(|p| p.prim_metadata_item(&path))?;
            self.multi();
        }
        self.expect(b'{', "Expected {")?;
        self.contents(&path)
    }

    /// The body of a prim or variant, through the closing brace.
    fn contents(&mut self, path: &Path) -> R<()> {
        let (mut children, mut props) = (vec![], vec![]);
        loop {
            self.multi();
            match self.word() {
                "" => break,
                "def" | "over" | "class" => {
                    self.prim(path, &mut children)?;
                    self.body_eol(false)?;
                }
                "variantSet" => {
                    self.variant_set(path)?;
                    self.body_eol(false)?;
                }
                _ => {
                    self.property(path, &mut props)?;
                    self.body_eol(true)?;
                }
            }
        }
        if !children.is_empty() {
            self.data.set(path, PRIM_CHILDREN, Value::TokenVector(children));
        }
        if !props.is_empty() {
            self.data.set(path, PROPERTIES, Value::TokenVector(props));
        }
        self.expect(b'}', "Expected }")
    }
    fn body_eol(&mut self, semicolon: bool) -> R<()> {
        self.end_of_line(semicolon)?;
        if self.i >= self.s.len() { Err(self.err("Expected }")) } else { Ok(()) }
    }

    fn variant_set(&mut self, prim: &Path) -> R<()> {
        self.i += "variantSet".len();
        self.sep()?;
        let set = self.string()?;
        if !Path::is_valid_variant_identifier(&set) {
            return Err(self.err(format!("\"{set}\" is not a valid variant set name")));
        }
        self.inline();
        self.expect(b'=', "Expected =")?;
        self.multi();
        self.expect(b'{', "Expected {")?;
        let mut names: Vec<Token> = vec![];
        loop {
            self.multi();
            if !matches!(self.peek(), Some(b'"' | b'\'')) {
                break;
            }
            let v = self.string()?;
            if !Path::is_valid_variant_identifier(&v) {
                return Err(self.err(format!("\"{v}\" is not a valid variant name")));
            }
            let p = prim.variant(set.as_str(), v.as_str());
            if !self.data.has_spec(&p) {
                let mut s = Spec::new(SpecType::Variant);
                s.set(SPECIFIER, Value::Specifier(Specifier::Over));
                self.data.specs.insert(p.clone(), s);
            }
            let v = Token::from(v);
            if !names.contains(&v) {
                names.push(v);
            }
            self.multi();
            if self.peek() == Some(b'(') {
                self.metadata(|q| q.prim_metadata_item(&p))?;
                self.multi();
            }
            self.expect(b'{', "Expected {")?;
            self.contents(&p)?;
        }
        self.expect(b'}', "Expected }")?;
        let sp = prim.variant(set.as_str(), "");
        if !self.data.has_spec(&sp) {
            self.data.specs.insert(sp.clone(), Spec::new(SpecType::VariantSet));
            let mut v = self.data.tokens(prim, VARIANT_SET_CHILDREN).to_vec();
            v.push(set.into());
            self.data.set(prim, VARIANT_SET_CHILDREN, Value::TokenVector(v));
        }
        self.data.set(&sp, VARIANT_CHILDREN, Value::TokenVector(names));
        Ok(())
    }

    fn property(&mut self, prim: &Path, props: &mut Vec<Token>) -> R<()> {
        let op = self.list_op_keyword();
        if op.is_some() {
            self.sep()?;
        }
        if op == Some(ListOpKind::Ordered) && matches!(self.word(), "nameChildren" | "properties") {
            let f = if self.base_ident()? == "nameChildren" { PRIM_ORDER } else { PROPERTY_ORDER };
            self.assign()?;
            let v = self.name_list()?.into_iter().map(Token::from).collect();
            self.data.set(prim, f, Value::TokenVector(v));
            return Ok(());
        }
        let custom = self.kw("custom");
        if custom {
            self.sep()?;
        }
        let varying = self.kw("varying");
        if varying {
            self.sep()?;
        }
        if self.kw("rel") {
            return self.relationship(prim, props, op, custom, varying);
        }
        if varying {
            return Err(self.err("Expected rel"));
        }
        self.attribute(prim, props, op, custom)
    }

    fn relationship(
        &mut self,
        prim: &Path,
        props: &mut Vec<Token>,
        op: Option<ListOpKind>,
        custom: bool,
        varying: bool,
    ) -> R<()> {
        self.sep()?;
        let name = Token::new(self.namespaced()?);
        let path = prim.property(&name);
        if !self.data.has_spec(&path) {
            props.push(name);
            self.data.specs.insert(path.clone(), Spec::new(SpecType::Relationship));
        }
        let v = if varying { Variability::Varying } else { Variability::Uniform };
        self.data.set(&path, VARIABILITY, Value::Variability(v));
        if custom {
            self.data.set(&path, CUSTOM, true);
        }
        let b = self.i;
        self.inline();
        if op.is_none() && self.eat(b'.') {
            self.inline();
            if !self.kw("default") {
                return Err(self.err("Expected default"));
            }
            self.assign()?;
            let t = self.path_ref()?.make_absolute(&prim.prim_path());
            self.data.set(&path, DEFAULT, Value::Path(t));
            return Ok(());
        }
        if op.is_none() && self.eat(b'[') {
            self.inline();
            let t = self.path_ref()?.make_absolute(&prim.prim_path());
            self.inline();
            self.expect(b']', "Expected ]")?;
            self.add_targets(&path, &[t], SpecType::RelationshipTarget, TARGET_CHILDREN);
            return Ok(());
        }
        if self.peek() == Some(b'=') {
            self.assign()?;
            let v = self.targets(prim)?;
            let kind = op.unwrap_or(ListOpKind::Explicit);
            if matches!(kind, ListOpKind::Explicit | ListOpKind::Added) {
                self.add_targets(&path, &v, SpecType::RelationshipTarget, TARGET_CHILDREN);
            }
            self.set_paths(&path, TARGET_PATHS, kind, v)?;
        } else {
            self.i = b;
        }
        if op.is_none() {
            let b = self.i;
            self.inline();
            if self.peek() == Some(b'(') {
                self.metadata(|p| match p.shared_metadata(&path, SpecType::Relationship)? {
                    true => Ok(()),
                    false => Err(p.err("Expected relationship metadata")),
                })?;
            } else {
                self.i = b;
            }
        }
        Ok(())
    }

    fn targets(&mut self, prim: &Path) -> R<Vec<Path>> {
        let anchor = prim.prim_path();
        let v = self.items(|p| p.path_ref())?;
        let mut out = Vec::with_capacity(v.len());
        for t in v {
            let t = t.make_absolute(&anchor);
            if t.is_empty() || t.is_root() || t.has_variant_selection() {
                return Err(self.err(format!(
                    "Target paths must be absolute, must not be the root and cannot contain variant selections: <{t}>"
                )));
            }
            out.push(t);
        }
        Ok(out)
    }

    fn add_targets(&mut self, path: &Path, targets: &[Path], ty: SpecType, list: &str) {
        let mut kids = match self.data.field(path, list) {
            Some(Value::PathVector(v)) => v.clone(),
            _ => vec![],
        };
        for t in targets {
            let p = path.target(t.clone());
            if !self.data.has_spec(&p) {
                self.data.specs.insert(p, Spec::new(ty));
                kids.push(t.clone());
            }
        }
        if !kids.is_empty() {
            self.data.set(path, list, Value::PathVector(kids));
        }
    }

    fn attribute(
        &mut self,
        prim: &Path,
        props: &mut Vec<Token>,
        op: Option<ListOpKind>,
        custom: bool,
    ) -> R<()> {
        let mut variability = Variability::Varying;
        if self.kw("uniform") || self.kw("config") {
            variability = Variability::Uniform;
            self.sep()?;
        }
        let type_name = self.type_name()?;
        self.sep()?;
        let name = Token::new(self.namespaced()?);
        let path = prim.property(&name);

        if !self.data.has_spec(&path) {
            props.push(name.clone());
            let mut s = Spec::new(SpecType::Attribute);
            s.set(CUSTOM, false);
            self.data.specs.insert(path.clone(), s);
        }
        if custom {
            self.data.set(&path, CUSTOM, true);
        }
        match self.data.field(&path, TYPE_NAME).and_then(Value::as_str) {
            Some(old) if old != type_name => {
                return Err(self.err(format!(
                    "attribute '{name}' already has type '{old}', cannot change to '{type_name}'"
                )));
            }
            Some(_) => {}
            None => {
                self.data.set(&path, TYPE_NAME, Token::new(&type_name));
            }
        }
        match self.data.field(&path, VARIABILITY) {
            Some(Value::Variability(v)) if *v != variability => {
                return Err(self.err(format!("attribute '{name}' already has a different variability")));
            }
            Some(_) => {}
            None => {
                self.data.set(&path, VARIABILITY, Value::Variability(variability));
            }
        }
        let ty = schema::find_type(&type_name);

        let b = self.i;
        self.inline();
        if self.eat(b'.') {
            self.inline();
            if self.kw("connect") {
                self.assign()?;
                let v = self.targets(prim)?;
                let kind = op.unwrap_or(ListOpKind::Explicit);
                if matches!(kind, ListOpKind::Explicit | ListOpKind::Added) {
                    self.add_targets(&path, &v, SpecType::Connection, CONNECTION_CHILDREN);
                }
                return self.set_paths(&path, CONNECTION_PATHS, kind, v);
            }
            if op.is_some() {
                return Err(self.err("Expected connect"));
            }
            if self.kw("timeSamples") {
                self.assign()?;
                return self.time_samples(prim, &path, ty);
            }
            if self.kw("spline") {
                self.assign()?;
                let kind = ty.filter(|t| !t.array && Spline::supports(t.kind));
                let kind = kind
                    .ok_or_else(|| self.err(format!("Unsupported spline value type {type_name}")))?
                    .kind;
                let s = self.spline(kind)?;
                self.data.set(&path, SPLINE, Value::Spline(Arc::new(s)));
                return Ok(());
            }
            return Err(self.err("Expected timeSamples, connect or spline"));
        }
        if op.is_some() {
            return Err(self.err("Expected .connect"));
        }
        if self.peek() == Some(b'=') {
            self.assign()?;
            let v = if self.kw("None") {
                Some(Value::Block)
            } else if self.kw("AnimationBlock") {
                Some(Value::AnimationBlock)
            } else {
                self.attribute_value(ty)?
            };
            if let Some(v) = v {
                let v = absolute_expression(v, prim);
                self.data.set(&path, DEFAULT, v);
            }
        } else {
            self.i = b;
        }
        let b = self.i;
        self.inline();
        if self.peek() == Some(b'(') {
            self.metadata(|p| match p.shared_metadata(&path, SpecType::Attribute)? {
                true => Ok(()),
                false => Err(p.err("Expected attribute metadata")),
            })?;
        } else {
            self.i = b;
        }
        Ok(())
    }

    /// A value or array edit. Values of unknown types are kept as text.
    fn attribute_value(&mut self, ty: Option<ValueType>) -> R<Option<Value>> {
        let Some(ty) = ty else {
            let t = self.recorded()?;
            return Ok(Some(Value::Unregistered(Unregistered::Text(t))));
        };
        if self.kw("edit") {
            return self.array_edit(ty).map(Some);
        }
        if self.peek() == Some(b'<') {
            return self.path_ref().map(|p| Some(Value::Path(p)));
        }
        if ty.kind == Kind::Opaque {
            return Err(self.err("opaque attributes cannot have a value"));
        }
        self.typed_value(ty).map(Some)
    }

    fn time_samples(&mut self, _prim: &Path, path: &Path, ty: Option<ValueType>) -> R<()> {
        self.expect(b'{', "Expected dictionary of time samples (x : y)")?;
        let mut s = TimeSamples::default();
        self.multi();
        while self.peek() != Some(b'}') {
            let t = self.f64()?;
            self.inline();
            self.expect(b':', "Expected :")?;
            self.inline();
            let v = if self.kw("None") { Some(Value::Block) } else { self.attribute_value(ty)? };
            if let Some(v) = v {
                // Files are nearly always in order already.
                match s.0.last() {
                    Some((last, _)) if *last >= t => s.insert(t, v),
                    _ => s.0.push((t, v)),
                }
            }
            if !self.comma() {
                break;
            }
        }
        self.multi();
        self.expect(b'}', "Expected }")?;
        self.data.set(path, TIME_SAMPLES, Value::TimeSamples(Arc::new(s)));
        Ok(())
    }

    fn spline(&mut self, kind: Kind) -> R<Spline> {
        let mut s = Spline::new(kind);
        let mut inner_loop = None;
        self.expect(b'{', "Expected {")?;
        self.multi();
        while self.peek() != Some(b'}') {
            match self.word() {
                "bezier" => {
                    self.i += 6;
                    s.curve = CurveType::Bezier;
                }
                "hermite" => {
                    self.i += 7;
                    s.curve = CurveType::Hermite;
                }
                w @ ("pre" | "post") => {
                    self.i += w.len();
                    self.inline();
                    self.expect(b':', "Expected :")?;
                    self.inline();
                    let e = self.extrapolation()?;
                    *(if w == "pre" { &mut s.pre } else { &mut s.post }) = e;
                }
                "loop" => {
                    self.i += 4;
                    self.inline();
                    self.expect(b':', "Expected :")?;
                    self.inline();
                    self.expect(b'(', "Expected (")?;
                    let mut l = [0.0; 5];
                    for (n, x) in l.iter_mut().enumerate() {
                        self.inline();
                        *x = self.f64()?;
                        self.inline();
                        if n < 4 {
                            self.expect(b',', "Expected ,")?;
                        }
                    }
                    self.expect(b')', "Expected )")?;
                    if l[2].fract() != 0.0 || l[3].fract() != 0.0 {
                        return Err(self.err("SplineLoopItem: Non-integer loop count"));
                    }
                    inner_loop = Some(l);
                }
                _ => {
                    let k = self.knot(&s)?;
                    s.insert(k);
                }
            }
            if !self.comma() {
                break;
            }
        }
        self.multi();
        self.expect(b'}', "Expected }")?;
        if let Some(l) = inner_loop {
            s.bake_inner_loop(l);
        }
        s.update_tangents();
        Ok(s)
    }

    fn extrapolation(&mut self) -> R<Extrapolation> {
        let w = self.base_ident()?;
        let mut e = Extrapolation::new(match w {
            "none" => ExtrapMode::Block,
            "held" => ExtrapMode::Held,
            "linear" => ExtrapMode::Linear,
            "sloped" => ExtrapMode::Sloped,
            "loop" => {
                self.sep()?;
                match self.base_ident()? {
                    "repeat" => ExtrapMode::LoopRepeat,
                    "reset" => ExtrapMode::LoopReset,
                    "oscillate" => ExtrapMode::LoopOscillate,
                    _ => return Err(self.err("Expected repeat, reset or oscillate")),
                }
            }
            _ => return Err(self.err("Expected an extrapolation mode")),
        });
        let b = self.i;
        self.inline();
        if self.peek() == Some(b'(') && (e.is_looping() || e.mode == ExtrapMode::Sloped) {
            self.i += 1;
            self.inline();
            let v = self.f64()?;
            self.inline();
            self.expect(b')', "Expected )")?;
            if e.is_looping() {
                e.loop_boundary = Some(v);
            } else {
                e.slope = v;
            }
        } else if e.mode == ExtrapMode::Sloped {
            return Err(self.err("Expected ("));
        } else {
            self.i = b;
        }
        Ok(e)
    }

    fn knot(&mut self, s: &Spline) -> R<Knot> {
        let mut k = Knot { time: self.f64()?, ..Default::default() };
        self.inline();
        self.expect(b':', "Expected :")?;
        self.inline();
        k.value = s.quantize(self.f64()?);
        let b = self.i;
        self.inline();
        if self.eat(b'&') {
            self.inline();
            k.pre_value = Some(k.value);
            k.value = s.quantize(self.f64()?);
        } else {
            self.i = b;
        }
        let b = self.i;
        self.inline();
        if !self.eat(b';') {
            self.i = b;
            return Ok(k);
        }
        self.inline();
        loop {
            match self.word() {
                "pre" => {
                    self.i += 3;
                    self.sep()?;
                    (k.pre_width, k.pre_slope, k.pre_algorithm) = self.tangent(s)?;
                }
                "post" => {
                    self.i += 4;
                    self.sep()?;
                    k.interp = match self.base_ident()? {
                        "none" => Interp::Block,
                        "held" => Interp::Held,
                        "linear" => Interp::Linear,
                        "curve" => Interp::Curve,
                        _ => return Err(self.err("Expected an interpolation mode")),
                    };
                    let b = self.i;
                    self.inline();
                    if self.peek() == Some(b'(') {
                        if self.i == b {
                            return Err(self.err("Expected spaces"));
                        }
                        (k.post_width, k.post_slope, k.post_algorithm) = self.tangent(s)?;
                    } else {
                        self.i = b;
                    }
                }
                _ if self.peek() == Some(b'{') => k.custom_data = self.dictionary()?,
                _ => return Err(self.err("Expected a knot parameter")),
            }
            let more = self.statement();
            if !more || !(self.peek() == Some(b'{') || matches!(self.word(), "pre" | "post")) {
                return Ok(k);
            }
        }
    }

    /// `(width, slope[, algorithm])`, or `(slope[, algorithm])`.
    fn tangent(&mut self, s: &Spline) -> R<(f64, f64, TangentAlgorithm)> {
        self.expect(b'(', "Expected (")?;
        self.inline();
        let mut nums = vec![self.f64()?];
        let mut algorithm = TangentAlgorithm::None;
        self.inline();
        while self.eat(b',') {
            self.inline();
            match self.word() {
                "custom" => algorithm = TangentAlgorithm::Custom,
                "autoEase" => algorithm = TangentAlgorithm::AutoEase,
                _ if nums.len() < 2 => {
                    nums.push(self.f64()?);
                    self.inline();
                    continue;
                }
                _ => return Err(self.err("Expected )")),
            }
            self.i = self.ident_end();
            self.inline();
            break;
        }
        self.expect(b')', "Expected )")?;
        let slope = s.quantize(nums[nums.len() - 1]);
        Ok((if nums.len() == 2 { nums[0] } else { 0.0 }, slope, algorithm))
    }
}

fn has_duplicates<T: Eq + std::hash::Hash>(v: &[T]) -> bool {
    let mut seen = std::collections::HashSet::new();
    v.iter().any(|x| !seen.insert(x))
}

/// Path expressions written in a prim are relative to it.
fn absolute_expression(v: Value, prim: &Path) -> Value {
    let anchor = prim.prim_path();
    let fix = |e: &PathExpression| PathExpression(pathexpr::make_absolute(&e.0, &anchor));
    match v {
        Value::PathExpression(e) => Value::PathExpression(fix(&e)),
        Value::PathExpressionArray(a) => {
            Value::PathExpressionArray(Arc::new(a.iter().map(fix).collect()))
        }
        v => v,
    }
}

/// Undo C-style escapes.
fn unescape(b: &[u8]) -> String {
    if !b.contains(&b'\\') {
        return bytes_to_string(b);
    }
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'\\' || i + 1 >= b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        let digits = |i: usize, radix: u32, max: usize| {
            b[i..].iter().take(max).take_while(|c| (**c as char).is_digit(radix)).count()
        };
        let number = |i: usize, n: usize, radix: u32| {
            b[i..i + n].iter().fold(0u32, |v, c| v * radix + (*c as char).to_digit(radix).unwrap()) as u8
        };
        match b[i] {
            b'a' => out.push(7),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(11),
            b'x' => {
                let n = digits(i + 1, 16, 2);
                out.push(number(i + 1, n, 16));
                i += n;
            }
            b'0'..=b'7' => {
                let n = digits(i, 8, 3);
                out.push(number(i, n, 8));
                i += n - 1;
            }
            c => out.push(c),
        }
        i += 1;
    }
    bytes_to_string(&out)
}
