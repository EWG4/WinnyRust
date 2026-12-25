//! Reads and computes what is written in the calculator.

use std::f64::consts::{E, PI};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Angle {
    #[default]
    Degrees,
    Radians,
    Gradians,
}

impl Angle {
    fn to_radians(self, value: f64) -> f64 {
        match self {
            Self::Degrees => value.to_radians(),
            Self::Radians => value,
            Self::Gradians => value * PI / 200.0,
        }
    }

    fn of_radians(self, value: f64) -> f64 {
        match self {
            Self::Degrees => value.to_degrees(),
            Self::Radians => value,
            Self::Gradians => value * 200.0 / PI,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Unfinished,
    DivisionByZero,
    Undefined,
    TooLarge,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Self::Unfinished => "Not finished",
            Self::DivisionByZero => "Cannot divide by zero",
            Self::Undefined => "Not defined",
            Self::TooLarge => "Too large",
        }
    }
}

type Result<T> = std::result::Result<T, Problem>;

struct Parser<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    angle: Angle,
    /// The value of `x`, for curves.
    x: f64,
    depth: usize,
}

/// The value of a line such as `2 + sin(30) × 4!`. Brackets may stay open at the end.
pub fn evaluate(text: &str, angle: Angle, x: f64) -> Result<f64> {
    let mut parser = Parser { rest: text.chars().peekable(), angle, x, depth: 0 };
    let value = parser.sum()?;
    if parser.next_sign().is_some() {
        return Err(Problem::Unfinished);
    }
    finite(value)
}

fn finite(value: f64) -> Result<f64> {
    if value.is_nan() {
        Err(Problem::Undefined)
    } else if value.is_infinite() {
        Err(Problem::TooLarge)
    } else {
        Ok(value)
    }
}

impl Parser<'_> {
    fn next_sign(&mut self) -> Option<char> {
        while self.rest.next_if(|c| c.is_whitespace()).is_some() {}
        self.rest.peek().copied()
    }

    fn take(&mut self, wanted: &[char]) -> Option<char> {
        self.next_sign().filter(|c| wanted.contains(c)).inspect(|_| _ = self.rest.next())
    }

    fn sum(&mut self) -> Result<f64> {
        let mut value = self.product()?;
        while let Some(sign) = self.take(&['+', '-', '−']) {
            // `200 + 10%` means ten percent of the 200.
            let (right, percent) = self.product_or_percent()?;
            let right = if percent { value * right } else { right };
            value = if sign == '+' { value + right } else { value - right };
        }
        Ok(value)
    }

    fn product_or_percent(&mut self) -> Result<(f64, bool)> {
        let before = self.rest.clone();
        let value = self.signed()?;
        if self.take(&['%']).is_some()
            && !matches!(self.next_sign(), Some('×' | '*' | '÷' | '/' | '^' | '('))
        {
            return Ok((value / 100.0, true));
        }
        self.rest = before;
        Ok((self.product()?, false))
    }

    fn product(&mut self) -> Result<f64> {
        let mut value = self.signed()?;
        loop {
            if self.take(&['%']).is_some() {
                value /= 100.0;
            } else if self.take(&['×', '*', '·']).is_some() {
                value *= self.signed()?;
            } else if self.take(&['÷', '/']).is_some() {
                let right = self.signed()?;
                if right == 0.0 {
                    return Err(Problem::DivisionByZero);
                }
                value /= right;
            } else if self.word("mod") {
                let right = self.signed()?;
                if right == 0.0 {
                    return Err(Problem::DivisionByZero);
                }
                value = value.rem_euclid(right);
            } else if self
                .next_sign()
                .is_some_and(|c| c == '(' || c.is_alphabetic() || c == '√' || c == 'π')
            {
                // `2π` and `3(4 + 1)`.
                value *= self.power()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn signed(&mut self) -> Result<f64> {
        if self.take(&['-', '−']).is_some() {
            // Of -2^2 the sign comes last.
            return Ok(-self.signed()?);
        }
        self.take(&['+']);
        self.power()
    }

    fn power(&mut self) -> Result<f64> {
        let mut value = self.atom()?;
        loop {
            match self.take(&['!', '²', '³', '^', '⁻']) {
                Some('!') => value = factorial(value)?,
                Some('²') => value *= value,
                Some('³') => value = value * value * value,
                Some('⁻') => {
                    self.take(&['¹']);
                    if value == 0.0 {
                        return Err(Problem::DivisionByZero);
                    }
                    value = 1.0 / value;
                }
                Some(_) => value = value.powf(self.signed()?),
                None => return Ok(value),
            }
        }
    }

    fn atom(&mut self) -> Result<f64> {
        let sign = self.next_sign().ok_or(Problem::Unfinished)?;
        if sign.is_ascii_digit() || sign == '.' {
            return self.number();
        }
        if self.take(&['(']).is_some() {
            return self.inside();
        }
        if self.take(&['√']).is_some() {
            let value = self.power()?;
            return if value < 0.0 { Err(Problem::Undefined) } else { Ok(value.sqrt()) };
        }
        if self.take(&['∛']).is_some() {
            return Ok(self.power()?.cbrt());
        }
        if self.take(&['π']).is_some() {
            return Ok(PI);
        }
        self.function()
    }

    /// What follows an opened bracket. The closing one may be missing at the end.
    fn inside(&mut self) -> Result<f64> {
        self.depth += 1;
        if self.depth > 100 {
            return Err(Problem::Unfinished);
        }
        let value = self.sum()?;
        if self.take(&[')']).is_none() && self.next_sign().is_some() {
            return Err(Problem::Unfinished);
        }
        self.depth -= 1;
        Ok(value)
    }

    fn number(&mut self) -> Result<f64> {
        let mut text = String::new();
        while let Some(c) = self.rest.next_if(|c| c.is_ascii_digit() || *c == '.' || *c == ',') {
            if c != ',' {
                text.push(c);
            }
        }
        // `1.5e-7`, but not `2e`, which is twice Euler's number.
        let mut ahead = self.rest.clone();
        if ahead.next() == Some('e') {
            let sign = ahead.next_if(|c| matches!(c, '+' | '-'));
            let digits: String =
                std::iter::from_fn(|| ahead.next_if(char::is_ascii_digit)).collect();
            if !digits.is_empty() && sign.is_some() {
                text.push('e');
                text.extend(sign);
                text.push_str(&digits);
                self.rest = ahead;
            }
        }
        text.parse().map_err(|_| Problem::Unfinished)
    }

    fn word(&mut self, wanted: &str) -> bool {
        self.next_sign();
        let mut ahead = self.rest.clone();
        let matches = wanted.chars().all(|c| ahead.next() == Some(c));
        if matches {
            self.rest = ahead;
        }
        matches
    }

    fn function(&mut self) -> Result<f64> {
        const NAMES: [&str; 24] = [
            "asinh", "acosh", "atanh", "asin", "acos", "atan", "sinh", "cosh", "tanh", "sin",
            "cos", "tan", "sec", "csc", "cot", "log", "ln", "abs", "exp", "floor", "ceil", "sqrt",
            "sign", "round",
        ];
        let Some(name) = NAMES.into_iter().find(|name| self.word(name)) else {
            if self.word("x") {
                return Ok(self.x);
            }
            if self.word("e") {
                return Ok(E);
            }
            return Err(Problem::Unfinished);
        };
        let value = if self.take(&['(']).is_some() { self.inside()? } else { self.power()? };
        let turn = self.angle.to_radians(value);
        // Exact where a rounded pi would leave a tiny rest.
        let clean = |value: f64| if value.abs() < 1e-15 { 0.0 } else { value };
        let divide = |value: f64| {
            let value = clean(value);
            if value == 0.0 { Err(Problem::Undefined) } else { Ok(1.0 / value) }
        };
        finite(match name {
            "sin" => clean(turn.sin()),
            "cos" => clean(turn.cos()),
            "tan" => clean(turn.sin()) * divide(turn.cos())?,
            "sec" => divide(turn.cos())?,
            "csc" => divide(turn.sin())?,
            "cot" => clean(turn.cos()) * divide(turn.sin())?,
            "asin" => self.angle.of_radians(value.asin()),
            "acos" => self.angle.of_radians(value.acos()),
            "atan" => self.angle.of_radians(value.atan()),
            "sinh" => value.sinh(),
            "cosh" => value.cosh(),
            "tanh" => value.tanh(),
            "asinh" => value.asinh(),
            "acosh" => value.acosh(),
            "atanh" => value.atanh(),
            "log" if value <= 0.0 => return Err(Problem::Undefined),
            "ln" if value <= 0.0 => return Err(Problem::Undefined),
            "log" => value.log10(),
            "ln" => value.ln(),
            "abs" => value.abs(),
            "exp" => value.exp(),
            "floor" => value.floor(),
            "ceil" => value.ceil(),
            "round" => value.round(),
            "sqrt" => value.sqrt(),
            _ => value.signum(),
        })
    }
}

fn factorial(value: f64) -> Result<f64> {
    if value < 0.0 || value.fract() != 0.0 {
        return Err(Problem::Undefined);
    }
    if value > 170.0 {
        return Err(Problem::TooLarge);
    }
    Ok((1..=value as u64).map(|n| n as f64).product())
}

/// With up to 15 digits, which hides that `0.1 + 0.2` is not exactly `0.3`.
pub fn show(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let size = value.abs();
    if !(1e-9..1e16).contains(&size) {
        let text = format!("{value:.9e}");
        let (number, power) = text.split_once('e').unwrap_or((&text, "0"));
        let number = if number.contains('.') {
            number.trim_end_matches('0').trim_end_matches('.')
        } else {
            number
        };
        let sign = if power.starts_with('-') { "" } else { "+" };
        return format!("{number}e{sign}{power}");
    }
    let whole = size.log10().floor() as i32 + 1;
    let digits = (15 - whole).clamp(0, 15) as usize;
    let text = format!("{value:.digits$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// With commas between thousands.
pub fn grouped(text: &str) -> String {
    let (sign, rest) = text.strip_prefix('-').map_or(("", text), |rest| ("-", rest));
    if rest.contains('e') || !rest.starts_with(|c: char| c.is_ascii_digit()) {
        return text.to_owned();
    }
    let (whole, part) = rest.find('.').map_or((rest, ""), |dot| rest.split_at(dot));
    format!("{sign}{}{part}", every(whole, 3, ','))
}

/// Puts `mark` between groups of digits, counted from the right.
pub fn every(digits: &str, group: usize, mark: char) -> String {
    let count = digits.chars().count();
    let mut text = String::with_capacity(count + count / group);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (count - index).is_multiple_of(group) {
            text.push(mark);
        }
        text.push(digit);
    }
    text
}

/// Whole numbers with a fixed number of bits.
pub mod bits {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Operator {
        Add,
        Subtract,
        Multiply,
        Divide,
        Modulo,
        And,
        Or,
        Xor,
        Nand,
        Nor,
        Left,
        Right,
        RotateLeft,
        RotateRight,
    }

    /// Cuts to `width` bits and extends the sign.
    pub fn fit(value: i64, width: u32) -> i64 {
        let spare = 64 - width;
        value << spare >> spare
    }

    pub fn apply(operator: Operator, a: i64, b: i64, width: u32) -> Option<i64> {
        use Operator::*;
        let mask = if width == 64 { u64::MAX } else { (1 << width) - 1 };
        let plain = a as u64 & mask;
        let turn = (b as u32) % width;
        let rotate = |by: u32| {
            if by == 0 { plain } else { (plain << by | plain >> (width - by)) & mask }
        };
        let far = !(0..i64::from(width)).contains(&b);
        let value = match operator {
            Add => a.wrapping_add(b),
            Subtract => a.wrapping_sub(b),
            Multiply => a.wrapping_mul(b),
            Divide if b == 0 => return None,
            Divide => a.wrapping_div(b),
            Modulo if b == 0 => return None,
            Modulo => a.wrapping_rem(b),
            And => a & b,
            Or => a | b,
            Xor => a ^ b,
            Nand => !(a & b),
            Nor => !(a | b),
            Left | Right if far => 0,
            Left => a << b,
            Right => a >> b,
            RotateLeft => rotate(turn) as i64,
            RotateRight => rotate((width - turn) % width) as i64,
        };
        Some(fit(value, width))
    }

    pub fn show(value: i64, base: u32, width: u32) -> String {
        if base == 10 {
            return value.to_string();
        }
        let mask = if width == 64 { u64::MAX } else { (1 << width) - 1 };
        let value = value as u64 & mask;
        match base {
            16 => format!("{value:X}"),
            8 => format!("{value:o}"),
            _ => format!("{value:b}"),
        }
    }

    /// `None` if it does not fit.
    pub fn parse(text: &str, base: u32, width: u32) -> Option<i64> {
        if base == 10 {
            let value: i64 = text.parse().ok()?;
            return (fit(value, width) == value).then_some(value);
        }
        let value = u64::from_str_radix(text, base).ok()?;
        (width == 64 || value >> width == 0).then(|| fit(value as i64, width))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> String {
        evaluate(text, Angle::Degrees, 0.0).map_or_else(|e| e.text().into(), show)
    }

    #[test]
    fn sums() {
        for (text, wanted) in [
            ("1 + 2 × 3", "7"),
            ("(1 + 2) × 3", "9"),
            ("0.1 + 0.2", "0.3"),
            ("-2²", "-4"),
            ("2^3^2", "512"),
            ("10 ÷ 4", "2.5"),
            ("1 ÷ 3", "0.333333333333333"),
            ("5!", "120"),
            ("200 + 10%", "220"),
            ("200 × 10%", "20"),
            ("200 − 50% × 2", "199"),
            ("2π", "6.28318530717959"),
            ("2(3 + 4", "14"),
            ("7 mod 3", "1"),
            ("√16 + ∛27", "7"),
            ("sin(30)", "0.5"),
            ("cos(90)", "0"),
            ("tan(45)", "1"),
            ("ln(e)", "1"),
            ("log(1000)", "3"),
            ("4⁻¹", "0.25"),
            ("1,234.5 × 2", "2469"),
            ("9999999999999999", "1e+16"),
            ("1.5e-12 × 2", "3e-12"),
            ("1 ÷ 0", "Cannot divide by zero"),
            ("tan(90)", "Not defined"),
            ("√(0 − 1)", "Not defined"),
            ("1 +", "Not finished"),
            ("171!", "Too large"),
            ("(2))", "Not finished"),
        ] {
            assert_eq!(value(text), wanted, "{text}");
        }
    }

    #[test]
    fn curves_and_angles() {
        assert_eq!(evaluate("x² + 2x + 1", Angle::Radians, 3.0), Ok(16.0));
        assert_eq!(evaluate("sin(π ÷ 2)", Angle::Radians, 0.0), Ok(1.0));
        assert_eq!(evaluate("asin(1)", Angle::Gradians, 0.0).map(show), Ok("100".into()));
        assert!(evaluate(&"(".repeat(5000), Angle::Radians, 0.0).is_err());
    }

    #[test]
    fn thousands() {
        assert_eq!(grouped("-1234567.891"), "-1,234,567.891");
        assert_eq!(grouped("123"), "123");
        assert_eq!(grouped("1e+20"), "1e+20");
        assert_eq!(every("11110000", 4, ' '), "1111 0000");
    }

    #[test]
    fn whole_numbers() {
        use bits::{Operator::*, apply, parse, show};
        assert_eq!(apply(Add, 127, 1, 8), Some(-128));
        assert_eq!(show(-1, 16, 16), "FFFF");
        assert_eq!(parse("FF", 16, 8), Some(-1));
        assert_eq!(parse("100", 16, 8), None);
        assert_eq!(parse("-129", 10, 8), None);
        assert_eq!(apply(RotateLeft, -128, 1, 8), Some(1));
        assert_eq!(apply(RotateRight, 1, 1, 64), Some(i64::MIN));
        assert_eq!(apply(Left, 1, 70, 64), Some(0));
        assert_eq!(apply(Divide, 1, 0, 64), None);
        assert_eq!(apply(Divide, i64::MIN, -1, 64), Some(i64::MIN));
        assert_eq!(apply(Nor, 0, 0, 32), Some(-1));
    }
}
