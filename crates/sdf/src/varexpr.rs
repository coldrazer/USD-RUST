//! Variable expressions such as `` `"${SHOW}_${VARIANT:default}"` ``, allowed
//! in asset paths, variant selections and sublayers.

use crate::value::{Dict, Value};
use std::collections::BTreeSet;

#[derive(Clone, PartialEq, Debug)]
pub enum ExprValue {
    None,
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<ExprValue>),
}
use ExprValue as V;

#[derive(Clone, Debug)]
enum Node {
    Const(V),
    /// Literal text, or a variable name with an optional fallback.
    Text(Vec<(bool, String, Option<Node>)>),
    Var(String, Option<Box<Node>>),
    List(Vec<Node>),
    Call(String, Vec<Node>),
}

pub fn is_expression(s: &str) -> bool {
    s.len() > 2 && s.starts_with('`') && s.ends_with('`')
}

/// Evaluate an expression, recording in `used` each variable that was read.
pub fn evaluate(s: &str, vars: &Dict, used: &mut BTreeSet<String>) -> Result<V, String> {
    let body = s.strip_prefix('`').and_then(|s| s.strip_suffix('`')).ok_or("not an expression")?;
    let mut p = P { c: body.chars().collect(), i: 0 };
    p.ws();
    let n = p.node(None)?;
    p.ws();
    if p.i != p.c.len() {
        return Err(format!("unexpected text at position {}", p.i));
    }
    Eval { vars, used, stack: vec![] }.eval(&n)
}

/// Evaluate where a string is wanted. Plain text passes through unchanged.
pub fn evaluate_string(s: &str, vars: &Dict, used: &mut BTreeSet<String>) -> Result<String, String> {
    if !is_expression(s) {
        return Ok(s.into());
    }
    match evaluate(s, vars, used)? {
        V::Str(s) => Ok(s),
        V::None => Ok(String::new()),
        v => Err(format!("expression evaluated to {v:?} but a string is required")),
    }
}

struct Eval<'a> {
    vars: &'a Dict,
    used: &'a mut BTreeSet<String>,
    stack: Vec<String>,
}

impl Eval<'_> {
    fn var(&mut self, name: &str) -> Result<Option<V>, String> {
        self.used.insert(name.into());
        if self.stack.iter().any(|s| s == name) {
            return Err(format!("circular variable substitution through '{name}'"));
        }
        let Some(v) = self.vars.get(name) else { return Ok(None) };
        let list = |v: Vec<V>| Ok(Some(V::List(v)));
        match v {
            Value::String(s) if is_expression(s) => {
                self.stack.push(name.into());
                let body = &s[1..s.len() - 1];
                let r = P { c: body.trim().chars().collect(), i: 0 }.node(None).and_then(|n| self.eval(&n));
                self.stack.pop();
                r.map(Some)
            }
            Value::String(s) => Ok(Some(V::Str(s.clone()))),
            Value::Token(s) => Ok(Some(V::Str(s.to_string()))),
            Value::Bool(b) => Ok(Some(V::Bool(*b))),
            Value::Int(i) => Ok(Some(V::Int(*i as i64))),
            Value::Int64(i) => Ok(Some(V::Int(*i))),
            Value::StringArray(a) => list(a.iter().cloned().map(V::Str).collect()),
            Value::BoolArray(a) => list(a.iter().copied().map(V::Bool).collect()),
            Value::IntArray(a) => list(a.iter().map(|i| V::Int(*i as i64)).collect()),
            Value::Int64Array(a) => list(a.iter().copied().map(V::Int).collect()),
            Value::Block => Ok(Some(V::None)),
            _ => Err(format!("variable '{name}' has an unsupported type")),
        }
    }

    fn eval(&mut self, n: &Node) -> Result<V, String> {
        match n {
            Node::Const(v) => Ok(v.clone()),
            Node::Text(parts) => {
                let mut out = String::new();
                for (is_var, text, fallback) in parts {
                    if !is_var {
                        out.push_str(text);
                        continue;
                    }
                    let v = match (self.var(text)?, fallback) {
                        (Some(v), _) => v,
                        (None, Some(f)) => self.eval(f)?,
                        // Left as is for something downstream to handle.
                        (None, None) => V::Str(format!("${{{text}}}")),
                    };
                    match v {
                        V::Str(s) => out.push_str(&s),
                        V::None => {}
                        _ => return Err(format!("string value required for variable '{text}'")),
                    }
                }
                Ok(V::Str(out))
            }
            Node::Var(name, fallback) => match (self.var(name)?, fallback) {
                (Some(v), _) => Ok(v),
                (None, Some(f)) => self.eval(f),
                (None, None) => Err(format!("no value for variable '{name}'")),
            },
            Node::List(v) => Ok(V::List(v.iter().map(|n| self.eval(n)).collect::<Result<_, _>>()?)),
            Node::Call(f, args) => self.call(f, args),
        }
    }

    fn call(&mut self, f: &str, args: &[Node]) -> Result<V, String> {
        let need = |lo: usize, hi: usize| {
            if (lo..=hi).contains(&args.len()) { Ok(()) } else { Err(format!("wrong number of arguments for {f}")) }
        };
        match f {
            "defined" => {
                need(1, usize::MAX)?;
                let mut all = true;
                for a in args {
                    let Node::Const(V::Str(s)) = a else {
                        let V::Str(s) = self.eval(a)? else { return Err("defined: expected a name".into()) };
                        self.used.insert(s.clone());
                        all &= self.vars.contains_key(&s);
                        continue;
                    };
                    self.used.insert(s.clone());
                    all &= self.vars.contains_key(s);
                }
                Ok(V::Bool(all))
            }
            "if" => {
                need(2, 3)?;
                match self.eval(&args[0])? {
                    V::Bool(true) => self.eval(&args[1]),
                    V::Bool(false) => args.get(2).map_or(Ok(V::None), |n| self.eval(n)),
                    _ => Err("if: condition must be a boolean value".into()),
                }
            }
            "and" | "or" => {
                need(2, usize::MAX)?;
                let mut r = f == "and";
                for a in args {
                    let V::Bool(b) = self.eval(a)? else { return Err(format!("{f}: invalid argument type")) };
                    if f == "and" { r &= b } else { r |= b }
                }
                Ok(V::Bool(r))
            }
            "not" => {
                need(1, 1)?;
                match self.eval(&args[0])? {
                    V::Bool(b) => Ok(V::Bool(!b)),
                    _ => Err("not: invalid argument type".into()),
                }
            }
            "eq" | "neq" | "lt" | "leq" | "gt" | "geq" => {
                need(2, 2)?;
                let o = match (self.eval(&args[0])?, self.eval(&args[1])?) {
                    (V::Str(a), V::Str(b)) => a.cmp(&b),
                    (V::Int(a), V::Int(b)) => a.cmp(&b),
                    (V::Bool(a), V::Bool(b)) => a.cmp(&b),
                    (V::None, V::None) if matches!(f, "eq" | "neq") => std::cmp::Ordering::Equal,
                    (a, b) => return Err(format!("{f}: cannot compare {a:?} and {b:?}")),
                };
                Ok(V::Bool(match f {
                    "eq" => o.is_eq(),
                    "neq" => o.is_ne(),
                    "lt" => o.is_lt(),
                    "leq" => o.is_le(),
                    "gt" => o.is_gt(),
                    _ => o.is_ge(),
                }))
            }
            "contains" => {
                need(2, 2)?;
                match (self.eval(&args[0])?, self.eval(&args[1])?) {
                    (V::List(l), v) => Ok(V::Bool(l.contains(&v))),
                    (V::Str(s), V::Str(t)) => Ok(V::Bool(s.contains(&t))),
                    _ => Err("contains: value to search must be a list or string".into()),
                }
            }
            "at" => {
                need(2, 2)?;
                let (v, i) = (self.eval(&args[0])?, self.eval(&args[1])?);
                let V::Int(i) = i else { return Err("at: index must be an integer".into()) };
                let pick = |n: usize| {
                    let i = if i < 0 { i + n as i64 } else { i };
                    usize::try_from(i).ok().filter(|i| *i < n).ok_or("at: index out of range".to_string())
                };
                match v {
                    V::List(l) => Ok(l[pick(l.len())?].clone()),
                    V::Str(s) => {
                        let i = pick(s.len())?;
                        Ok(V::Str(s.get(i..i + 1).unwrap_or("").into()))
                    }
                    _ => Err("at: only supported for lists or strings".into()),
                }
            }
            "len" => {
                need(1, 1)?;
                match self.eval(&args[0])? {
                    V::List(l) => Ok(V::Int(l.len() as i64)),
                    V::Str(s) => Ok(V::Int(s.len() as i64)),
                    _ => Err("len: unsupported type".into()),
                }
            }
            _ => Err(format!("unknown function '{f}'")),
        }
    }
}

struct P {
    c: Vec<char>,
    i: usize,
}
impl P {
    fn ws(&mut self) {
        while self.c.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }
    fn eat(&mut self, c: char) -> bool {
        let ok = self.c.get(self.i) == Some(&c);
        self.i += ok as usize;
        ok
    }
    fn word(&mut self) -> String {
        let b = self.i;
        while self.c.get(self.i).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
            self.i += 1;
        }
        self.c[b..self.i].iter().collect()
    }
    fn err<T>(&self, m: &str) -> Result<T, String> {
        Err(format!("{m} at position {}", self.i))
    }

    /// `quote` is the enclosing string's delimiter when parsing a fallback
    /// inside `"${...}"`.
    fn node(&mut self, quote: Option<char>) -> Result<Node, String> {
        match self.c.get(self.i).copied() {
            Some(q @ ('"' | '\'')) if Some(q) != quote => {
                self.i += 1;
                self.text(q)
            }
            Some('[') => {
                self.i += 1;
                Ok(Node::List(self.args(']', quote)?))
            }
            Some('$') => {
                self.i += 1;
                if !self.eat('{') {
                    return self.err("expected {");
                }
                let (name, fallback) = self.variable(quote)?;
                Ok(Node::Var(name, fallback.map(Box::new)))
            }
            Some(c) if c == '-' || c.is_ascii_digit() => {
                let b = self.i;
                self.i += 1;
                while self.c.get(self.i).is_some_and(char::is_ascii_digit) {
                    self.i += 1;
                }
                let t: String = self.c[b..self.i].iter().collect();
                t.parse().map(|v| Node::Const(V::Int(v))).map_err(|_| format!("bad integer '{t}'"))
            }
            Some(c) if c.is_alphabetic() || c == '_' => {
                let w = self.word();
                match w.as_str() {
                    "True" | "true" => return Ok(Node::Const(V::Bool(true))),
                    "False" | "false" => return Ok(Node::Const(V::Bool(false))),
                    "None" | "none" => return Ok(Node::Const(V::None)),
                    _ => {}
                }
                if !self.eat('(') {
                    return self.err("expected (");
                }
                Ok(Node::Call(w, self.args(')', quote)?))
            }
            _ => self.err("unexpected character"),
        }
    }
    fn args(&mut self, close: char, quote: Option<char>) -> Result<Vec<Node>, String> {
        let mut v = vec![];
        self.ws();
        if self.eat(close) {
            return Ok(v);
        }
        loop {
            // `defined(NAME)` takes bare names.
            let save = self.i;
            let w = self.word();
            self.ws();
            let bare = !w.is_empty()
                && !w.starts_with(|c: char| c.is_ascii_digit())
                && !matches!(w.as_str(), "True" | "true" | "False" | "false" | "None" | "none")
                && matches!(self.c.get(self.i), Some(c) if *c == ',' || *c == close);
            if bare {
                v.push(Node::Const(V::Str(w)));
            } else {
                self.i = save;
                v.push(self.node(quote)?);
            }
            self.ws();
            if self.eat(close) {
                return Ok(v);
            }
            if !self.eat(',') {
                return self.err("expected , or closing bracket");
            }
            self.ws();
        }
    }
    /// The rest of `${NAME}` or `${NAME:fallback}`.
    fn variable(&mut self, quote: Option<char>) -> Result<(String, Option<Node>), String> {
        let name = self.word();
        if name.is_empty() {
            return self.err("variables must have a name");
        }
        let fallback = if self.eat(':') {
            self.ws();
            let n = self.node(quote)?;
            self.ws();
            Some(n)
        } else {
            None
        };
        if !self.eat('}') {
            return self.err("missing ending '}'");
        }
        Ok((name, fallback))
    }
    fn text(&mut self, q: char) -> Result<Node, String> {
        let mut parts = vec![];
        let mut lit = String::new();
        loop {
            match self.c.get(self.i).copied() {
                None => return self.err("missing ending quote"),
                Some(c) if c == q => {
                    self.i += 1;
                    if !lit.is_empty() {
                        parts.push((false, lit, None));
                    }
                    return Ok(Node::Text(parts));
                }
                Some('\\') => {
                    self.i += 1;
                    if let Some(c) = self.c.get(self.i) {
                        if !matches!(c, '$' | '`' | '"' | '\'' | '\\') {
                            lit.push('\\');
                        }
                        lit.push(*c);
                        self.i += 1;
                    }
                }
                Some('$') if self.c.get(self.i + 1) == Some(&'{') => {
                    self.i += 2;
                    let (n, f) = self.variable(Some(q))?;
                    if !lit.is_empty() {
                        parts.push((false, std::mem::take(&mut lit), None));
                    }
                    parts.push((true, n, f));
                }
                Some(c) => {
                    lit.push(c);
                    self.i += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates() {
        let vars = Dict::from([
            ("A".to_string(), "x".into()),
            ("B".to_string(), "`\"${A}y\"`".into()),
            ("N".to_string(), Value::Int64(3)),
            ("L".to_string(), vec!["p".to_string(), "q".to_string()].into()),
            ("LOOP".to_string(), "`${LOOP}`".into()),
        ]);
        let ev = |s: &str| evaluate(s, &vars, &mut BTreeSet::new());
        let s = |t: &str| Ok(V::Str(t.into()));
        assert_eq!(ev(r#"`"a_${A}_${B}.usd"`"#), s("a_x_xy.usd"));
        assert_eq!(ev(r#"`"${MISSING}/${MISSING:'d'}"`"#), s("${MISSING}/d"));
        assert_eq!(ev("`if(and(eq(${A}, 'x'), lt(${N}, 4)), ${B}, 'no')`"), s("xy"));
        assert_eq!(ev("`at(${L}, -1)`"), s("q"));
        assert_eq!(ev("`contains(${L}, 'p')`"), Ok(V::Bool(true)));
        assert_eq!(ev("`defined(A, ZZZ)`"), Ok(V::Bool(false)));
        assert_eq!(ev("`len(${L})`"), Ok(V::Int(2)));
        assert!(ev("`${LOOP}`").is_err());
        assert!(ev("`\"unterminated`").is_err());
    }
}
