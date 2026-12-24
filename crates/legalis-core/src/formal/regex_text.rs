//! Texts a regular expression matches: candidates for the bridge.
//!
//! When an assignment says that the text of an attribute matches the
//! regular expression of a `Pattern` condition, [`super::to_context`]
//! needs a text that does. This module writes candidate texts from the
//! expression itself, for a subset of the syntax of the `regex` crate:
//! literals, escaped characters, `\d \w \s` and their negations, classes
//! with ranges (and the ASCII classes `[:alpha:]` and the like), `.`,
//! groups (`(...)`, `(?:...)`, named groups, flag groups except `x`),
//! alternation, the repetitions `* + ? {n} {n,} {n,m}` (also lazy), and the
//! assertions `^ $ \A \z \b \B`.
//!
//! Nothing here is trusted. The bridge tests every candidate with
//! [`crate::pattern::is_match`], and the context it returns must read back
//! as the assignment; an expression outside the subset simply has no
//! candidates. Parsing is bounded by [`crate::pattern::MAX_PATTERN_LEN`]
//! and [`crate::pattern::MAX_NEST`] and refuses anything it does not know;
//! writing a candidate is bounded by a step budget as well as by its
//! length, so nested repetitions of an empty body cost bounded work.
//!
//! [`matches_every_text`] is the one answer used as a fact of the
//! reading: an expression that can match the empty string without any
//! assertion matches every text (an unanchored search finds the empty
//! match at the start), so lowering states it as a domain formula.

use crate::pattern::{MAX_NEST, MAX_PATTERN_LEN, is_match};

/// How many variants of choices (alternative, member of a class, count of
/// a repetition) are written per expression.
const VARIANTS: usize = 6;
/// The longest candidate written, in bytes.
const MAX_TEXT: usize = 4096;
/// The most nodes visited while one candidate is written. A repetition of
/// a body that writes nothing does not grow the text, so the text limit
/// alone does not bound the work: `(?:(?:){1000}){1000}` would visit a
/// million nodes. A candidate whose writing needs more steps is dropped.
const MAX_STEPS: usize = 1 << 16;
/// Characters tried for a negated class.
const POOL: [char; 10] = ['a', 'x', '0', 'Z', ' ', '_', '-', '.', 'é', '#'];

/// The parsed expression.
enum Node {
    Empty,
    Char(char),
    Set {
        ranges: Vec<(char, char)>,
        negated: bool,
    },
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
    },
    Assert,
}

const DIGIT: &[(char, char)] = &[('0', '9')];
const WORD: &[(char, char)] = &[('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')];
const SPACE: &[(char, char)] = &[(' ', ' '), ('\t', '\r')];

fn set(ranges: &[(char, char)], negated: bool) -> Node {
    Node::Set {
        ranges: ranges.to_vec(),
        negated,
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn alternation(&mut self, depth: u32) -> Option<Node> {
        if depth > MAX_NEST {
            return None;
        }
        let mut branches = vec![self.concat(depth)?];
        while self.eat('|') {
            branches.push(self.concat(depth)?);
        }
        Some(if branches.len() == 1 {
            branches.pop()?
        } else {
            Node::Alt(branches)
        })
    }

    fn concat(&mut self, depth: u32) -> Option<Node> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom(depth)?;
            items.push(self.quantified(atom)?);
        }
        Some(Node::Concat(items))
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        self.chars[start..self.pos]
            .iter()
            .collect::<String>()
            .parse()
            .ok()
    }

    fn quantified(&mut self, atom: Node) -> Option<Node> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                self.pos += 1;
                let min = self.number()?;
                let max = if self.eat(',') {
                    if self.peek() == Some('}') {
                        None
                    } else {
                        Some(self.number()?)
                    }
                } else {
                    Some(min)
                };
                if self.peek() != Some('}') || max.is_some_and(|m| m < min) {
                    return None;
                }
                (min, max)
            }
            _ => return Some(atom),
        };
        self.pos += 1;
        // A lazy repetition matches the same texts.
        self.eat('?');
        if matches!(self.peek(), Some('*' | '+' | '?' | '{')) {
            return None;
        }
        Some(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
        })
    }

    fn atom(&mut self, depth: u32) -> Option<Node> {
        match self.next()? {
            '(' => self.group(depth),
            '[' => self.class(),
            '.' => Some(set(&[('\n', '\n')], true)),
            '^' | '$' => Some(Node::Assert),
            '\\' => self.escape(),
            '*' | '+' | '?' | '{' | ')' | '|' => None,
            c => Some(Node::Char(c)),
        }
    }

    fn group(&mut self, depth: u32) -> Option<Node> {
        if self.eat('?') && !self.eat(':') {
            if self.eat('P') || self.peek() == Some('<') {
                if !self.eat('<') {
                    return None;
                }
                while self.next()? != '>' {}
            } else {
                // Flags, then ')' (flags for the rest of the group) or ':'.
                loop {
                    match self.next()? {
                        'i' | 'm' | 's' | 'U' | 'u' | 'R' | '-' => {}
                        ')' => return Some(Node::Empty),
                        ':' => break,
                        _ => return None,
                    }
                }
            }
        }
        let inner = self.alternation(depth + 1)?;
        self.eat(')').then_some(inner)
    }

    fn escape(&mut self) -> Option<Node> {
        Some(match self.next()? {
            'd' => set(DIGIT, false),
            'D' => set(DIGIT, true),
            'w' => set(WORD, false),
            'W' => set(WORD, true),
            's' => set(SPACE, false),
            'S' => set(SPACE, true),
            'b' | 'B' | 'A' | 'z' => Node::Assert,
            c => Node::Char(self.escaped_char(c)?),
        })
    }

    /// The character an escape outside the class shorthands stands for.
    fn escaped_char(&mut self, c: char) -> Option<char> {
        match c {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'f' => Some('\x0C'),
            'v' => Some('\x0B'),
            'x' => {
                let digits: String = if self.eat('{') {
                    let mut d = String::new();
                    loop {
                        match self.next()? {
                            '}' => break,
                            h => d.push(h),
                        }
                    }
                    d
                } else {
                    [self.next()?, self.next()?].iter().collect()
                };
                char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
            }
            // `\<`, `\>` and the like are assertions in recent versions of
            // the syntax; only punctuation that is certainly a literal.
            c if c.is_ascii_punctuation() && !matches!(c, '<' | '>') => Some(c),
            ' ' => Some(' '),
            _ => None,
        }
    }

    fn class(&mut self) -> Option<Node> {
        let negated = self.eat('^');
        let mut ranges: Vec<(char, char)> = Vec::new();
        let mut first = true;
        loop {
            let c = self.next()?;
            match c {
                ']' if !first => break,
                '[' => {
                    if !self.eat(':') {
                        return None;
                    }
                    let mut name = String::new();
                    while self.peek() != Some(':') {
                        name.push(self.next()?);
                    }
                    self.pos += 1;
                    if !self.eat(']') {
                        return None;
                    }
                    ranges.extend_from_slice(posix(&name)?);
                }
                '&' | '~' if self.peek() == Some(c) => return None,
                '-' if self.peek() == Some('-') => return None,
                '\\' => match self.next()? {
                    'd' => ranges.extend_from_slice(DIGIT),
                    'w' => ranges.extend_from_slice(WORD),
                    's' => ranges.extend_from_slice(SPACE),
                    e => {
                        let lo = self.escaped_char(e)?;
                        ranges.push(self.range_from(lo)?);
                    }
                },
                lo => ranges.push(self.range_from(lo)?),
            }
            first = false;
        }
        Some(Node::Set { ranges, negated })
    }

    /// `lo` alone, or `lo-hi` when a range follows.
    fn range_from(&mut self, lo: char) -> Option<(char, char)> {
        if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|c| *c != ']') {
            self.pos += 1;
            let hi = match self.next()? {
                '\\' => {
                    let e = self.next()?;
                    self.escaped_char(e)?
                }
                '[' => return None,
                h => h,
            };
            (lo <= hi).then_some((lo, hi))
        } else {
            Some((lo, lo))
        }
    }
}

fn posix(name: &str) -> Option<&'static [(char, char)]> {
    let ranges: &'static [(char, char)] = match name {
        "alpha" => &[('a', 'z'), ('A', 'Z')],
        "digit" => DIGIT,
        "alnum" => &[('a', 'z'), ('A', 'Z'), ('0', '9')],
        "upper" => &[('A', 'Z')],
        "lower" => &[('a', 'z')],
        "space" => SPACE,
        "word" => WORD,
        "xdigit" => &[('0', '9'), ('a', 'f'), ('A', 'F')],
        _ => return None,
    };
    Some(ranges)
}

fn parse(pattern: &str) -> Option<Node> {
    if pattern.len() > MAX_PATTERN_LEN {
        return None;
    }
    let mut p = Parser {
        chars: pattern.chars().collect(),
        pos: 0,
    };
    let node = p.alternation(0)?;
    (p.pos == p.chars.len()).then_some(node)
}

fn inside(ranges: &[(char, char)], c: char) -> bool {
    ranges.iter().any(|(lo, hi)| *lo <= c && c <= *hi)
}

/// The member of a set that variant `k` picks.
fn member(ranges: &[(char, char)], negated: bool, k: usize) -> Option<char> {
    let mut options: Vec<char> = Vec::new();
    if negated {
        options.extend(POOL.iter().copied().filter(|c| !inside(ranges, *c)));
    } else {
        let mids = ranges.iter().filter_map(|(lo, hi)| {
            char::from_u32(u32::from(*lo) + (u32::from(*hi) - u32::from(*lo)) / 2)
        });
        let all = ranges
            .iter()
            .map(|r| r.0)
            .chain(ranges.iter().map(|r| r.1))
            .chain(mids);
        for c in all {
            if !options.contains(&c) {
                options.push(c);
            }
        }
    }
    options.get(k % options.len().max(1)).copied()
}

/// Writes the text variant `k` of `node` gives, visiting at most `steps`
/// more nodes (`None` when the budget or [`MAX_TEXT`] is exceeded). The
/// depth of the tree is bounded by the parser (groups nest at most
/// [`MAX_NEST`] deep, and a repetition wraps one atom).
fn write(node: &Node, k: usize, out: &mut String, steps: &mut usize) -> Option<()> {
    *steps = steps.checked_sub(1)?;
    if out.len() > MAX_TEXT {
        return None;
    }
    match node {
        Node::Empty | Node::Assert => {}
        Node::Char(c) => out.push(*c),
        Node::Set { ranges, negated } => out.push(member(ranges, *negated, k)?),
        Node::Concat(items) => {
            for (i, item) in items.iter().enumerate() {
                write(item, k.wrapping_add(i), out, steps)?;
            }
        }
        Node::Alt(branches) => write(branches.get(k % branches.len().max(1))?, k, out, steps)?,
        Node::Repeat { node, min, max } => {
            let extra = u32::try_from(k % 3).unwrap_or(0);
            let wanted = min.saturating_add(extra);
            let count = max.map_or(wanted, |m| wanted.min(m));
            if count as usize > MAX_TEXT {
                return None;
            }
            for i in 0..count {
                write(node, k.wrapping_add(i as usize), out, steps)?;
            }
        }
    }
    Some(())
}

/// Candidate texts that `pattern` may match, most likely first. Empty when
/// the expression is outside the subset of the module documentation. Not
/// one of them is known to match: the caller tests each.
pub(crate) fn candidates(pattern: &str) -> Vec<String> {
    let Some(node) = parse(pattern) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for k in 0..VARIANTS {
        let mut text = String::new();
        let mut steps = MAX_STEPS;
        if write(&node, k, &mut text, &mut steps).is_some() && !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

/// Small changes of a text, tried when it must also fail to match some
/// expressions.
pub(crate) fn mutations(text: &str) -> Vec<String> {
    vec![
        format!("{text}x"),
        format!("x{text}"),
        format!("{text} "),
        format!(" {text}"),
        text.to_uppercase(),
        text.to_lowercase(),
    ]
}

/// Whether the node can match the empty string without passing an
/// assertion.
fn nullable(node: &Node) -> bool {
    match node {
        Node::Empty => true,
        Node::Char(_) | Node::Set { .. } | Node::Assert => false,
        Node::Concat(items) => items.iter().all(nullable),
        Node::Alt(branches) => branches.iter().any(nullable),
        Node::Repeat { node, min, .. } => *min == 0 || nullable(node),
    }
}

/// Whether `pattern` matches every text: it can match the empty string
/// without an assertion, so an unanchored search finds that match at the
/// start of any text. `false` when this is not certain (the expression is
/// outside the subset, or uses an assertion on the way).
pub(crate) fn matches_every_text(pattern: &str) -> bool {
    let certain = pattern.is_empty() || parse(pattern).is_some_and(|n| nullable(&n));
    // The parse is checked against the engine on a few texts as well.
    certain
        && ["", "a", " ", "\n", "0", "é"]
            .iter()
            .all(|t| is_match(pattern, t) == Ok(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_candidate_matches(pattern: &str) -> bool {
        candidates(pattern)
            .iter()
            .any(|t| is_match(pattern, t) == Ok(true))
    }

    #[test]
    fn candidates_match_common_expressions() {
        for p in [
            "^yes$",
            "^[0-9]{3}$",
            r"^\d{3}-\d{4}$",
            "^(ja|nein)$",
            r"^[A-Z][a-z]+(?: [A-Z][a-z]+)*$",
            r"^\w+@\w+\.(com|org)$",
            "^a+b?c*$",
            "^(?i)OK$",
            r"^[^0-9]{2,4}$",
            r"^[[:alpha:]]{2}\s\x41$",
            r"^(?P<y>\d{4})-(?<m>\d{2})$",
            r"\bword\b",
            "colou?r",
        ] {
            assert!(some_candidate_matches(p), "{p}: {:?}", candidates(p));
        }
    }

    #[test]
    fn expressions_outside_the_subset_have_no_candidates() {
        for p in [r"\p{Greek}", "(?x) a b", "[a&&b]", "a{", "(", r"\<a"] {
            assert!(candidates(p).is_empty(), "{p}: {:?}", candidates(p));
        }
    }

    #[test]
    fn only_expressions_that_match_everything_are_said_to() {
        for p in ["", "a*", "(x)?", "(?:b|)", "z{0}", "(?i)q*"] {
            assert!(matches_every_text(p), "{p}");
        }
        for p in [
            "a", "^$", "^a*$", r"\b", "a+", "[^x]*y", r"\p{L}*", "(?x) a*",
        ] {
            assert!(!matches_every_text(p), "{p}");
        }
    }

    #[test]
    fn deep_or_long_expressions_are_refused_not_overflowed() {
        let deep = format!("{}a{}", "(".repeat(200), ")".repeat(200));
        assert!(candidates(&deep).is_empty());
        let long = "a".repeat(MAX_PATTERN_LEN + 1);
        assert!(candidates(&long).is_empty());
        assert!(candidates("a{100000}").is_empty());
    }

    /// Runs `candidates` on a thread and waits a bounded time for it, so a
    /// test of unbounded work fails instead of hanging.
    fn candidates_within(pattern: &str, seconds: u64) -> Option<Vec<String>> {
        let (send, receive) = std::sync::mpsc::channel();
        let owned = pattern.to_string();
        std::thread::spawn(move || {
            let _ = send.send(candidates(&owned));
        });
        receive
            .recv_timeout(std::time::Duration::from_secs(seconds))
            .ok()
    }

    /// Nested counted repetitions of a body that writes nothing: the work
    /// is the product of the counts while the text does not grow
    /// (gatekeeper finding: a 39-byte expression kept `to_context` busy for
    /// minutes). Every candidate is bounded by a step budget.
    #[test]
    fn nested_empty_repetitions_are_bounded_work() {
        for pattern in [
            "(?:(?:(?:(?:){300}){300}){300}){300}yes",
            "(?:(?:(?:){1000}){1000}){1000}x",
            &format!("{}x{}y", "(?:".repeat(12), "){1000}".repeat(12)),
        ] {
            let found = candidates_within(pattern, 20);
            assert!(found.is_some(), "{pattern}: no answer within 20 s");
        }
        // Honest bodies that vary with the variant still work.
        assert!(some_candidate_matches("^(?:|a){3}b$"));
        assert!(some_candidate_matches("^(?:ab){2}(?:c|d){3}$"));
    }
}
