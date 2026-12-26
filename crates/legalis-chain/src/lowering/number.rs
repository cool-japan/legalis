//! Exact numbers of a condition: the decimal that a statute states, not the
//! binary fraction an `f64` stores for it, and linear formulas over them.

use std::collections::BTreeMap;

/// A rational number in lowest terms with a positive denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ratio {
    num: i128,
    den: i128,
}

const TOO_LARGE: &str = "its numbers are too large or too precise for exact integer arithmetic";

fn gcd(a: u128, b: u128) -> u128 {
    let (mut a, mut b) = (a, b);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

impl Ratio {
    pub(crate) const ZERO: Self = Self { num: 0, den: 1 };
    pub(crate) const ONE: Self = Self { num: 1, den: 1 };

    fn new(num: i128, den: i128) -> Result<Self, String> {
        if den == 0 || num == i128::MIN || den == i128::MIN {
            return Err(TOO_LARGE.to_string());
        }
        let divisor = i128::try_from(gcd(num.unsigned_abs(), den.unsigned_abs()).max(1))
            .map_err(|_| TOO_LARGE.to_string())?;
        let sign = if den < 0 { -1 } else { 1 };
        Ok(Self {
            num: num / divisor * sign,
            den: den / divisor * sign,
        })
    }

    /// The shortest decimal that reads back as `value` (`0.2` for the `f64`
    /// nearest to 0.2): the number the statute was written with.
    pub(crate) fn from_f64(value: f64) -> Result<Self, String> {
        if !value.is_finite() {
            return Err(format!("{value} is not a finite number"));
        }
        Self::parse(&format!("{value}"))
    }

    /// Reads digits with an optional sign and decimal point.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let mut all = String::with_capacity(digits.len());
        all.push_str(whole);
        all.push_str(fraction);
        if all.is_empty() || !all.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("'{text}' is not a decimal number"));
        }
        let magnitude: i128 = all.parse().map_err(|_| TOO_LARGE.to_string())?;
        let scale = u32::try_from(fraction.len())
            .ok()
            .and_then(|places| 10_i128.checked_pow(places))
            .ok_or_else(|| TOO_LARGE.to_string())?;
        Self::new(if negative { -magnitude } else { magnitude }, scale)
    }

    pub(crate) fn is_zero(self) -> bool {
        self.num == 0
    }

    pub(crate) fn is_negative(self) -> bool {
        self.num < 0
    }

    pub(crate) fn den(self) -> i128 {
        self.den
    }

    pub(crate) fn neg(self) -> Self {
        Self {
            num: -self.num,
            den: self.den,
        }
    }

    pub(crate) fn add(self, other: Self) -> Result<Self, String> {
        let sum = || {
            let left = self.num.checked_mul(other.den)?;
            let right = other.num.checked_mul(self.den)?;
            Some((left.checked_add(right)?, self.den.checked_mul(other.den)?))
        };
        let (num, den) = sum().ok_or_else(|| TOO_LARGE.to_string())?;
        Self::new(num, den)
    }

    pub(crate) fn mul(self, other: Self) -> Result<Self, String> {
        let product = || {
            Some((
                self.num.checked_mul(other.num)?,
                self.den.checked_mul(other.den)?,
            ))
        };
        let (num, den) = product().ok_or_else(|| TOO_LARGE.to_string())?;
        Self::new(num, den)
    }

    fn inverse(self) -> Result<Self, String> {
        if self.num == 0 {
            return Err("it divides by zero".to_string());
        }
        Self::new(self.den, self.num)
    }

    /// `self * scale`, which the caller chose as a multiple of the
    /// denominator, as a magnitude.
    pub(crate) fn scaled_magnitude(self, scale: i128) -> Result<u64, String> {
        let scaled = self
            .num
            .checked_mul(scale)
            .filter(|n| n % self.den == 0)
            .map(|n| n / self.den)
            .ok_or_else(|| TOO_LARGE.to_string())?;
        u64::try_from(scaled.unsigned_abs())
            .ok()
            .filter(|n| *n <= MAX_COEFFICIENT)
            .ok_or_else(|| TOO_LARGE.to_string())
    }
}

/// The largest coefficient or constant of a scaled comparison. With 64-bit
/// inputs every side stays far below 2^127, so 128-bit arithmetic never
/// overflows (the number of terms is bounded by the caller).
pub(crate) const MAX_COEFFICIENT: u64 = 1 << 56;

/// The least common multiple of the denominators.
pub(crate) fn common_scale(numbers: impl Iterator<Item = Ratio>) -> Result<i128, String> {
    let mut scale: i128 = 1;
    for number in numbers {
        let divisor = i128::try_from(gcd(scale.unsigned_abs(), number.den.unsigned_abs()))
            .map_err(|_| TOO_LARGE.to_string())?;
        scale = (scale / divisor.max(1))
            .checked_mul(number.den())
            .ok_or_else(|| TOO_LARGE.to_string())?;
    }
    Ok(scale)
}

/// `constant + Σ coefficient * variable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Linear {
    pub(crate) constant: Ratio,
    pub(crate) terms: BTreeMap<String, Ratio>,
}

impl Linear {
    pub(crate) fn number(value: Ratio) -> Self {
        Self {
            constant: value,
            terms: BTreeMap::new(),
        }
    }

    pub(crate) fn variable(name: &str) -> Self {
        Self {
            constant: Ratio::ZERO,
            terms: BTreeMap::from([(name.to_string(), Ratio::ONE)]),
        }
    }

    pub(crate) fn scale(mut self, factor: Ratio) -> Result<Self, String> {
        self.constant = self.constant.mul(factor)?;
        for coefficient in self.terms.values_mut() {
            *coefficient = coefficient.mul(factor)?;
        }
        Ok(self)
    }

    /// Terms whose coefficients cancel stay, with coefficient zero: the
    /// evaluator still needs the variable to exist.
    pub(crate) fn add(mut self, other: Self) -> Result<Self, String> {
        self.constant = self.constant.add(other.constant)?;
        for (name, coefficient) in other.terms {
            let sum = match self.terms.get(&name) {
                Some(existing) => existing.add(coefficient)?,
                None => coefficient,
            };
            self.terms.insert(name, sum);
        }
        Ok(self)
    }

    fn as_number(&self) -> Option<Ratio> {
        self.terms.is_empty().then_some(self.constant)
    }
}

/// The limits of the formula evaluator of legalis-core.
const MAX_FORMULA_LEN: usize = 4096;
const MAX_NESTING: usize = 64;

/// Reads a formula of the grammar that `Condition::Calculation` evaluates
/// (numbers, variables, `+ - * /`, parentheses) as a linear expression.
///
/// # Errors
///
/// Why it is not one: products or quotients of variables, comparisons,
/// syntax errors, limits.
pub(crate) fn parse_linear(formula: &str) -> Result<Linear, String> {
    if formula.len() > MAX_FORMULA_LEN {
        return Err(format!(
            "the formula is longer than {MAX_FORMULA_LEN} bytes"
        ));
    }
    let mut parser = Parser {
        rest: formula.trim_start(),
        depth: 0,
    };
    let value = parser.sum()?;
    match parser.rest.chars().next() {
        None => Ok(value),
        Some('<' | '>' | '=' | '!') => {
            Err("the formula contains a comparison, which is not linear".to_string())
        }
        Some(c) => Err(format!(
            "the formula has an unexpected '{}'",
            c.escape_default()
        )),
    }
}

struct Parser<'a> {
    rest: &'a str,
    depth: usize,
}

impl Parser<'_> {
    fn eat(&mut self, c: char) -> bool {
        match self.rest.strip_prefix(c) {
            Some(rest) => {
                self.rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
                true
            }
            None => false,
        }
    }

    fn take_while(&mut self, wanted: impl Fn(char) -> bool) -> &str {
        let end = self.rest.find(|c| !wanted(c)).unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        taken
    }

    fn sum(&mut self) -> Result<Linear, String> {
        let mut left = self.product()?;
        loop {
            if self.eat('+') {
                left = left.add(self.product()?)?;
            } else if self.eat('-') {
                left = left.add(self.product()?.scale(Ratio::ONE.neg())?)?;
            } else {
                return Ok(left);
            }
        }
    }

    fn product(&mut self) -> Result<Linear, String> {
        let mut left = self.unary()?;
        loop {
            if self.eat('*') {
                let right = self.unary()?;
                left = match (left.as_number(), right.as_number()) {
                    (_, Some(factor)) => left.scale(factor)?,
                    (Some(factor), None) => right.scale(factor)?,
                    (None, None) => {
                        return Err("the formula multiplies two variables".to_string());
                    }
                };
            } else if self.eat('/') {
                let divisor = self
                    .unary()?
                    .as_number()
                    .ok_or("the formula divides by a variable")?;
                left = left.scale(divisor.inverse()?)?;
            } else {
                return Ok(left);
            }
        }
    }

    fn unary(&mut self) -> Result<Linear, String> {
        let mut negative = false;
        while self.eat('-') {
            negative = !negative;
        }
        let value = self.primary()?;
        if negative {
            value.scale(Ratio::ONE.neg())
        } else {
            Ok(value)
        }
    }

    fn primary(&mut self) -> Result<Linear, String> {
        if self.eat('(') {
            if self.depth >= MAX_NESTING {
                return Err(format!("the formula is nested deeper than {MAX_NESTING}"));
            }
            self.depth += 1;
            let value = self.sum()?;
            self.depth -= 1;
            return if self.eat(')') {
                Ok(value)
            } else if self.rest.starts_with(['<', '>', '=', '!']) {
                Err("the formula contains a comparison, which is not linear".to_string())
            } else {
                Err("the formula lacks a closing parenthesis".to_string())
            };
        }
        match self.rest.chars().next() {
            Some(c) if c.is_ascii_digit() || c == '.' => {
                let digits = self.take_while(|c| c.is_ascii_digit() || c == '.');
                Ratio::parse(digits).map(Linear::number)
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => Ok(Linear::variable(
                self.take_while(|c| c.is_ascii_alphanumeric() || c == '_'),
            )),
            Some(c) => Err(format!(
                "the formula has an unexpected '{}'",
                c.escape_default()
            )),
            None => Err("the formula ends too early".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ratio(num: i128, den: i128) -> Ratio {
        Ratio { num, den }
    }

    #[test]
    fn decimals_are_the_ones_written() {
        assert_eq!(Ratio::from_f64(0.2), Ok(ratio(1, 5)));
        assert_eq!(Ratio::from_f64(-1.25), Ok(ratio(-5, 4)));
        assert_eq!(
            Ratio::from_f64(1e20),
            Ok(ratio(100_000_000_000_000_000_000, 1))
        );
        assert!(Ratio::from_f64(f64::NAN).is_err());
        assert!(Ratio::from_f64(1e300).is_err());
        assert!(Ratio::from_f64(1e-60).is_err());
    }

    #[test]
    fn linear_formulas() {
        let linear = parse_linear("(income - 1000) * 0.2 + 3 * children / 4 - -7").unwrap();
        assert_eq!(linear.constant, ratio(-193, 1));
        assert_eq!(linear.terms["income"], ratio(1, 5));
        assert_eq!(linear.terms["children"], ratio(3, 4));
    }

    #[test]
    fn everything_else_is_refused() {
        for bad in [
            "",
            "a * b",
            "1 / a",
            "a / 0",
            "a > 3",
            "(a > 3) * 2",
            "a +",
            "(a",
            "a b",
            "1.2.3",
            "a ; b",
            "a = 3",
        ] {
            assert!(parse_linear(bad).is_err(), "{bad}");
        }
        assert!(parse_linear(&"(".repeat(5000)).is_err());
        assert!(parse_linear(&"(".repeat(100)).is_err());
    }
}
