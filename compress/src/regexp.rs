//! A JavaScript regexp matcher for the sources terser evaluates: `regexp_is_safe`
//! (`/^[\\/|\0\s\w^$.[\]()]*$/`) admits no quantifiers, so a pattern is alternation,
//! groups, classes, anchors, `.` and escapes, and matching only backtracks through `|`.
//! Anything outside that (the `u` / `v` flags, `\u{..}`, a malformed pattern) is
//! `None`: the caller leaves the call unevaluated.

#[derive(Debug)]
enum Re {
    Unit(u16),
    Any,
    Class { negated: bool, items: Vec<Item> },
    Start,
    End,
    WordBoundary(bool),
    Group(Box<Re>, usize),
    Alt(Vec<Re>),
    Seq(Vec<Re>),
    Backref(usize),
}

#[derive(Debug)]
enum Item {
    Unit(u16),
    Digit(bool),
    Word(bool),
    Space(bool),
}

pub(crate) struct Regex {
    re: Re,
    groups: usize,
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    global: bool,
    sticky: bool,
}

pub(crate) struct Match {
    pub start: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
}

struct Parser<'a> {
    src: &'a [u16],
    pos: usize,
    groups: usize,
}

fn is_word(u: u16) -> bool {
    u < 128 && ((u as u8).is_ascii_alphanumeric() || u == b'_' as u16)
}

fn is_space(u: u16) -> bool {
    char::from_u32(u as u32).is_some_and(crate::natives::is_js_space)
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.src.get(self.pos).copied()
    }

    fn alt(&mut self) -> Option<Re> {
        let mut alts = vec![self.seq()?];
        while self.peek() == Some(b'|' as u16) {
            self.pos += 1;
            alts.push(self.seq()?);
        }
        Some(if alts.len() == 1 {
            alts.pop()?
        } else {
            Re::Alt(alts)
        })
    }

    fn seq(&mut self) -> Option<Re> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            match c {
                0x7c | 0x29 => break,
                0x28 => {
                    self.pos += 1;
                    self.groups += 1;
                    let index = self.groups;
                    let inner = self.alt()?;
                    if self.peek() != Some(0x29) {
                        return None;
                    }
                    self.pos += 1;
                    items.push(Re::Group(Box::new(inner), index));
                }
                0x5b => items.push(self.class()?),
                0x5e => {
                    self.pos += 1;
                    items.push(Re::Start);
                }
                0x24 => {
                    self.pos += 1;
                    items.push(Re::End);
                }
                0x2e => {
                    self.pos += 1;
                    items.push(Re::Any);
                }
                0x5c => {
                    self.pos += 1;
                    items.push(self.escape(false)?);
                }
                0x5d | 0x7b | 0x7d | 0x2a | 0x2b | 0x3f => return None,
                _ => {
                    self.pos += 1;
                    items.push(Re::Unit(c));
                }
            }
        }
        Some(Re::Seq(items))
    }

    fn hex(&mut self, n: usize) -> Option<u16> {
        let digits = self.src.get(self.pos..self.pos + n)?;
        let mut v: u32 = 0;
        for d in digits {
            v = v * 16 + char::from_u32(*d as u32)?.to_digit(16)?;
        }
        self.pos += n;
        Some(v as u16)
    }

    /// After `\`. In a class `\b` is a backspace and backreferences are octal escapes.
    fn escape(&mut self, in_class: bool) -> Option<Re> {
        let c = self.peek()?;
        self.pos += 1;
        let ch = char::from_u32(c as u32)?;
        let unit = |u: u16| Some(Re::Unit(u));
        let class = |item: Item| {
            Some(Re::Class {
                negated: false,
                items: vec![item],
            })
        };
        match ch {
            'd' => class(Item::Digit(true)),
            'D' => class(Item::Digit(false)),
            'w' => class(Item::Word(true)),
            'W' => class(Item::Word(false)),
            's' => class(Item::Space(true)),
            'S' => class(Item::Space(false)),
            'b' if in_class => unit(8),
            'b' => Some(Re::WordBoundary(true)),
            'B' if !in_class => Some(Re::WordBoundary(false)),
            'n' => unit(10),
            'r' => unit(13),
            't' => unit(9),
            'v' => unit(11),
            'f' => unit(12),
            'c' => match self.peek().and_then(|u| char::from_u32(u as u32)) {
                Some(l) if l.is_ascii_alphabetic() => {
                    self.pos += 1;
                    unit(l as u16 % 32)
                }
                _ => {
                    self.pos -= 1;
                    unit(b'\\' as u16)
                }
            },
            'x' => {
                let save = self.pos;
                match self.hex(2) {
                    Some(v) => unit(v),
                    None => {
                        self.pos = save;
                        unit(b'x' as u16)
                    }
                }
            }
            'u' => {
                let save = self.pos;
                match self.hex(4) {
                    Some(v) => unit(v),
                    None => {
                        self.pos = save;
                        unit(b'u' as u16)
                    }
                }
            }
            '0' if !self.peek().is_some_and(|u| (0x30..=0x39).contains(&u)) => unit(0),
            '1'..='9' if !in_class => {
                let mut n = ch as usize - '0' as usize;
                while let Some(d) = self.peek().filter(|u| (0x30..=0x39).contains(u)) {
                    n = n * 10 + (d - 0x30) as usize;
                    self.pos += 1;
                }
                Some(Re::Backref(n))
            }
            // Octal escapes and the rest of Annex B are not ported.
            '0'..='9' => None,
            _ => unit(c),
        }
    }

    fn class(&mut self) -> Option<Re> {
        self.pos += 1;
        let negated = self.peek() == Some(0x5e);
        if negated {
            self.pos += 1;
        }
        let mut items = Vec::new();
        loop {
            let c = self.peek()?;
            self.pos += 1;
            match c {
                0x5d => break,
                0x5c => match self.escape(true)? {
                    Re::Unit(u) => items.push(Item::Unit(u)),
                    Re::Class {
                        items: mut inner, ..
                    } => items.append(&mut inner),
                    _ => return None,
                },
                0x2d => return None,
                _ => items.push(Item::Unit(c)),
            }
        }
        Some(Re::Class { negated, items })
    }
}

/// `Canonicalize` without the `u` flag: the upper case of a unit when it is one unit
/// and does not map a non-ASCII unit into ASCII.
fn canonicalize(u: u16) -> u16 {
    let Some(c) = char::from_u32(u as u32) else {
        return u;
    };
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(x), None) if (x as u32) < 0x10000 => {
            if (x as u32) < 128 && u >= 128 {
                u
            } else {
                x as u16
            }
        }
        _ => u,
    }
}

impl Regex {
    pub(crate) fn new(source: &str, flags: &str) -> Option<Self> {
        if flags.contains('u') || flags.contains('v') {
            return None;
        }
        let src: Vec<u16> = source.encode_utf16().collect();
        let mut p = Parser {
            src: &src,
            pos: 0,
            groups: 0,
        };
        let re = if source == "(?:)" {
            Re::Seq(Vec::new())
        } else {
            p.alt()?
        };
        if p.pos != src.len() {
            return None;
        }
        Some(Regex {
            re,
            groups: p.groups,
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
            global: flags.contains('g'),
            sticky: flags.contains('y'),
        })
    }

    fn eq(&self, a: u16, b: u16) -> bool {
        a == b || (self.ignore_case && canonicalize(a) == canonicalize(b))
    }

    fn item_matches(&self, item: &Item, c: u16) -> bool {
        match item {
            Item::Unit(u) => self.eq(*u, c),
            Item::Digit(yes) => (0x30..=0x39).contains(&c) == *yes,
            Item::Word(yes) => is_word(c) == *yes,
            Item::Space(yes) => is_space(c) == *yes,
        }
    }

    fn at(
        &self,
        re: &Re,
        input: &[u16],
        pos: usize,
        caps: &mut Vec<Option<(usize, usize)>>,
        k: &mut dyn FnMut(usize, &mut Vec<Option<(usize, usize)>>) -> bool,
    ) -> bool {
        let line_end = |u: u16| matches!(u, 10 | 13 | 0x2028 | 0x2029);
        match re {
            Re::Unit(u) => pos < input.len() && self.eq(*u, input[pos]) && k(pos + 1, caps),
            Re::Any => {
                pos < input.len() && (self.dot_all || !line_end(input[pos])) && k(pos + 1, caps)
            }
            Re::Class { negated, items } => {
                pos < input.len()
                    && items.iter().any(|i| self.item_matches(i, input[pos])) != *negated
                    && k(pos + 1, caps)
            }
            Re::Start => (pos == 0 || (self.multiline && line_end(input[pos - 1]))) && k(pos, caps),
            Re::End => {
                (pos == input.len() || (self.multiline && line_end(input[pos]))) && k(pos, caps)
            }
            Re::WordBoundary(yes) => {
                let before = pos > 0 && is_word(input[pos - 1]);
                let after = pos < input.len() && is_word(input[pos]);
                ((before != after) == *yes) && k(pos, caps)
            }
            Re::Group(inner, index) => {
                let saved = caps[*index - 1];
                let ok = self.at(inner, input, pos, caps, &mut |end, caps| {
                    let before = caps[*index - 1];
                    caps[*index - 1] = Some((pos, end));
                    if k(end, caps) {
                        return true;
                    }
                    caps[*index - 1] = before;
                    false
                });
                if !ok {
                    caps[*index - 1] = saved;
                }
                ok
            }
            Re::Alt(alts) => alts.iter().any(|alt| self.at(alt, input, pos, caps, k)),
            Re::Seq(items) => self.seq(items, input, pos, caps, k),
            Re::Backref(n) => {
                if *n > self.groups {
                    return false;
                }
                match caps[*n - 1] {
                    None => k(pos, caps),
                    Some((a, b)) => {
                        let len = b - a;
                        pos + len <= input.len()
                            && (0..len).all(|i| self.eq(input[a + i], input[pos + i]))
                            && k(pos + len, caps)
                    }
                }
            }
        }
    }

    fn seq(
        &self,
        items: &[Re],
        input: &[u16],
        pos: usize,
        caps: &mut Vec<Option<(usize, usize)>>,
        k: &mut dyn FnMut(usize, &mut Vec<Option<(usize, usize)>>) -> bool,
    ) -> bool {
        match items.split_first() {
            None => k(pos, caps),
            Some((first, rest)) => self.at(first, input, pos, caps, &mut |next, caps| {
                self.seq(rest, input, next, caps, k)
            }),
        }
    }

    /// The match starting exactly at `pos`.
    fn match_at(&self, input: &[u16], pos: usize) -> Option<Match> {
        let mut caps = vec![None; self.groups];
        let mut end = None;
        let mut groups = Vec::new();
        if self.at(&self.re, input, pos, &mut caps, &mut |e, caps| {
            end = Some(e);
            groups = caps.clone();
            true
        }) {
            return Some(Match {
                start: pos,
                end: end?,
                groups,
            });
        }
        None
    }

    /// `RegExpBuiltinExec` from `from` (`lastIndex`). The outer `None` is "not ported".
    pub(crate) fn exec(&self, input: &[u16], from: usize) -> Option<Option<Match>> {
        if self.sticky {
            return Some(if from <= input.len() {
                self.match_at(input, from)
            } else {
                None
            });
        }
        for pos in from..=input.len() {
            if let Some(m) = self.match_at(input, pos) {
                return Some(Some(m));
            }
        }
        Some(None)
    }

    /// `String.prototype.replace` with this regexp and a replacement string.
    pub(crate) fn replace(&self, input: &[u16], rep: &[u16]) -> Option<Vec<u16>> {
        let mut out = Vec::new();
        let mut last = 0;
        let mut at = 0;
        loop {
            let Some(m) = self.exec(input, at)? else {
                break;
            };
            out.extend_from_slice(&input[last..m.start]);
            out.extend(crate::natives::expand_replacement(
                rep, input, m.start, m.end, &m.groups,
            )?);
            last = m.end;
            if !self.global {
                break;
            }
            at = if m.end == m.start { m.end + 1 } else { m.end };
            if at > input.len() {
                break;
            }
        }
        out.extend_from_slice(&input[last.min(input.len())..]);
        Some(out)
    }

    /// `String.prototype.split` with this regexp (`@@split`, no limit).
    pub(crate) fn split(&self, input: &[u16]) -> Option<Vec<Vec<u16>>> {
        let size = input.len();
        if size == 0 {
            return Some(if self.match_at(input, 0).is_some() {
                Vec::new()
            } else {
                vec![Vec::new()]
            });
        }
        let mut out = Vec::new();
        let mut p = 0;
        let mut q = 0;
        while q < size {
            match self.match_at(input, q) {
                Some(m) if m.end != p && m.end <= size => {
                    out.push(input[p..q].to_vec());
                    for g in &m.groups {
                        match g {
                            Some((a, b)) => out.push(input[*a..*b].to_vec()),
                            // An unmatched group is `undefined` in the result.
                            None => return None,
                        }
                    }
                    p = m.end;
                    q = p;
                }
                _ => q += 1,
            }
        }
        out.push(input[p..].to_vec());
        Some(out)
    }
}

/// `new RegExp(source, flags)` does not throw: groups and classes are closed and no
/// escape ends the pattern; with `u` the escapes must be ones the unicode grammar has.
/// The `v` flag's class syntax is not checked: such a pattern counts as invalid.
pub(crate) fn valid_pattern(source: &str, flags: &str) -> bool {
    if flags.contains('v') {
        return false;
    }
    let unicode = flags.contains('u');
    let chars: Vec<char> = source.chars().collect();
    let groups = {
        let mut n = 0;
        let mut i = 0;
        let mut in_class = false;
        while i < chars.len() {
            match chars[i] {
                '\\' => i += 1,
                '[' => in_class = true,
                ']' => in_class = false,
                '(' if !in_class => n += 1,
                _ => {}
            }
            i += 1;
        }
        n
    };
    let mut depth = 0i32;
    let mut in_class = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                let Some(&e) = chars.get(i + 1) else {
                    return false;
                };
                if unicode {
                    let hex = |from: usize, n: usize| {
                        chars
                            .get(from..from + n)
                            .is_some_and(|d| d.iter().all(|c| c.is_ascii_hexdigit()))
                    };
                    let ok = match e {
                        'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'n' | 'r' | 't' | 'v' | 'f' | '/'
                        | '\\' | '^' | '$' | '.' | '(' | ')' | '[' | ']' | '|' | '*' | '+'
                        | '?' | '{' | '}' => true,
                        'b' | 'B' => true,
                        '0' => !chars.get(i + 2).is_some_and(|d| d.is_ascii_digit()),
                        '1'..='9' => {
                            let mut j = i + 1;
                            let mut v = 0usize;
                            while j < chars.len() && chars[j].is_ascii_digit() {
                                v = v * 10 + chars[j] as usize - '0' as usize;
                                j += 1;
                            }
                            !in_class && v <= groups
                        }
                        'c' => chars.get(i + 2).is_some_and(|l| l.is_ascii_alphabetic()),
                        'x' => hex(i + 2, 2),
                        'u' => hex(i + 2, 4),
                        _ => false,
                    };
                    if !ok {
                        return false;
                    }
                }
                i += 2;
                continue;
            }
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '(' if !in_class => depth += 1,
            ')' if !in_class => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            ']' if unicode => return false,
            _ => {}
        }
        i += 1;
    }
    depth == 0 && !in_class
}
