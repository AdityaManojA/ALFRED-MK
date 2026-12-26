//! calculate: expression parser and units.
use std::sync::LazyLock;

use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, text};
use regex::Regex;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "calculate",
            "Exact arithmetic, percentages and unit conversion (length, weight, volume, area, \
             speed, time, temperature, data, energy). Always use it for sums beyond trivial ones \
             instead of working them out yourself. For money between currencies use \
             convert_currency.",
            calculate,
        )
        .param("expression", string("e.g. '18% of 2450', '(3+4)*sqrt(16)', or just the amount to convert."))
        .param("from_unit", string("For a conversion, e.g. 'feet'."))
        .param("to_unit", string("For a conversion, e.g. 'cm'."))
        .required(&["expression"]),
    );
}

fn calculate(a: &Args, _: &ToolCtx) -> Res<String> {
    let expression = a.str("expression");
    let (src, dst) = (a.str("from_unit"), a.str("to_unit"));
    let answer = evaluate(&expression).and_then(|value| {
        if src.is_empty() || dst.is_empty() {
            return Ok(format!("{expression} = {}", show(value)));
        }
        let converted = convert(value.float(), &src, &dst)?;
        Ok(format!("{} {src} = {} {dst}", show(value), show(Num::Float(converted))))
    });
    Ok(answer.unwrap_or_else(|e| match e {
        Fail::Zero => "That divides by zero.".into(),
        Fail::Syntax => format!("I could not read '{}' as a sum.", text::head(&expression, 80)),
        Fail::Bad(why) => format!("I cannot work that out: {why}."),
    }))
}

const TOO_LARGE: &str = "that number is too large";
const ONLY: &str = "only numbers, + - * / ^ % and common functions work here";
const MAX_CHARS: usize = 300;
const MAX_DEPTH: usize = 100;

#[derive(Debug)]
enum Fail {
    Syntax,
    Zero,
    Bad(String),
}
fn bad<T>(why: &str) -> Result<T, Fail> {
    Err(Fail::Bad(why.into()))
}

#[derive(Debug, Clone, Copy)]
enum Num {
    // shortcut: whole numbers past i128 become f64 (Python kept every digit); add a bigint if asked
    Int(i128),
    Float(f64),
}
impl Num {
    fn float(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }
    /// A float that is whole and fits becomes an integer.
    fn whole(f: f64) -> Result<Num, Fail> {
        if !f.is_finite() {
            return bad(TOO_LARGE);
        }
        Ok(if f.abs() < 1.7e38 { Num::Int(f as i128) } else { Num::Float(f) })
    }
}

// ---- tokens ----
#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Int(i128),
    Float(f64),
    Name(String),
    Op(&'static str),
}

fn tokens(text: &str) -> Result<Vec<Tok>, Fail> {
    let c: Vec<char> = text.chars().collect();
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let (mut out, mut i) = (vec![], 0);
    while let Some(&ch) = c.get(i) {
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '0' && matches!(c.get(i + 1), Some('x' | 'X' | 'o' | 'O' | 'b' | 'B')) {
            let radix = match c.get(i + 1) {
                Some('x' | 'X') => 16,
                Some('o' | 'O') => 8,
                _ => 2,
            };
            let start = i + 2;
            i = start;
            while c.get(i).is_some_and(|x| x.is_alphanumeric() || *x == '_') {
                i += 1;
            }
            let word: String = c[start..i].iter().filter(|&&x| x != '_').collect();
            out.push(Tok::Int(i128::from_str_radix(&word, radix).map_err(|_| Fail::Syntax)?));
        } else if ch.is_ascii_digit() || (ch == '.' && digit(i + 1)) {
            let start = i;
            let mut float = false;
            while digit(i) || c.get(i) == Some(&'_') {
                i += 1;
            }
            if c.get(i) == Some(&'.') {
                float = true;
                i += 1;
                while digit(i) || c.get(i) == Some(&'_') {
                    i += 1;
                }
            }
            let sign = usize::from(matches!(c.get(i + 1), Some('+' | '-')));
            if matches!(c.get(i), Some('e' | 'E')) && digit(i + 1 + sign) {
                float = true;
                i += 1 + sign;
                while digit(i) {
                    i += 1;
                }
            }
            let word: String = c[start..i].iter().filter(|&&x| x != '_').collect();
            // "007" and "2abc" are not numbers
            let leading_zero =
                !float && word.len() > 1 && word.starts_with('0') && !word.trim_matches('0').is_empty();
            if leading_zero || c.get(i).is_some_and(|x| x.is_alphanumeric()) {
                return Err(Fail::Syntax);
            }
            out.push(match word.parse::<i128>() {
                Ok(n) if !float => Tok::Int(n),
                _ => Tok::Float(word.parse().map_err(|_| Fail::Syntax)?),
            });
        } else if ch.is_alphabetic() || ch == '_' {
            let start = i;
            while c.get(i).is_some_and(|x| x.is_alphanumeric() || *x == '_') {
                i += 1;
            }
            out.push(Tok::Name(c[start..i].iter().collect::<String>().to_lowercase()));
        } else {
            let next = c.get(i + 1).copied();
            let op = match ch {
                '*' if next == Some('*') => "**",
                '/' if next == Some('/') => "//",
                '*' => "*",
                '/' => "/",
                '+' => "+",
                '-' => "-",
                '%' => "%",
                '(' => "(",
                ')' => ")",
                ',' => ",",
                '\'' | '"' | '[' | ']' | '{' | '}' | '<' | '>' | '=' | '&' | '|' | '~' | '@' | '.' | ':' => {
                    return bad(ONLY);
                }
                _ => return Err(Fail::Syntax),
            };
            i += op.len();
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

// ---- parser ----
enum Node {
    Num(Num),
    Name(String),
    Neg(Box<Node>),
    Pos(Box<Node>),
    Bin(&'static str, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

struct Parser {
    toks: std::iter::Peekable<std::vec::IntoIter<Tok>>,
    depth: usize,
}
impl Parser {
    fn eat(&mut self, ops: &[&str]) -> Option<&'static str> {
        match self.toks.peek() {
            Some(&Tok::Op(op)) if ops.contains(&op) => {
                self.toks.next();
                Some(op)
            }
            _ => None,
        }
    }
    fn sum(&mut self) -> Result<Node, Fail> {
        let mut left = self.product()?;
        while let Some(op) = self.eat(&["+", "-"]) {
            left = Node::Bin(op, Box::new(left), Box::new(self.product()?));
        }
        Ok(left)
    }
    fn product(&mut self) -> Result<Node, Fail> {
        let mut left = self.unary()?;
        while let Some(op) = self.eat(&["*", "/", "//", "%"]) {
            left = Node::Bin(op, Box::new(left), Box::new(self.unary()?));
        }
        Ok(left)
    }
    /// Every recursion passes through here, so this one counter bounds the stack.
    fn unary(&mut self) -> Result<Node, Fail> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return bad("that expression is nested too deeply");
        }
        let node = match self.eat(&["+", "-"]) {
            Some("-") => Node::Neg(Box::new(self.unary()?)),
            Some(_) => Node::Pos(Box::new(self.unary()?)),
            None => self.power()?,
        };
        self.depth -= 1;
        Ok(node)
    }
    fn power(&mut self) -> Result<Node, Fail> {
        let base = self.atom()?;
        Ok(match self.eat(&["**"]) {
            Some(op) => Node::Bin(op, Box::new(base), Box::new(self.unary()?)),
            None => base,
        })
    }
    fn atom(&mut self) -> Result<Node, Fail> {
        match self.toks.next() {
            Some(Tok::Int(i)) => Ok(Node::Num(Num::Int(i))),
            Some(Tok::Float(f)) => Ok(Node::Num(Num::Float(f))),
            Some(Tok::Name(name)) => {
                if self.eat(&["("]).is_none() {
                    return Ok(Node::Name(name));
                }
                let mut args = vec![];
                while self.eat(&[")"]).is_none() {
                    args.push(self.sum()?);
                    if self.eat(&[","]).is_none() {
                        self.eat(&[")"]).ok_or(Fail::Syntax)?;
                        break;
                    }
                }
                Ok(Node::Call(name, args))
            }
            Some(Tok::Op("(")) => {
                let inner = self.sum()?;
                match self.toks.next() {
                    Some(Tok::Op(")")) => Ok(inner),
                    Some(Tok::Op(",")) => bad(ONLY),
                    _ => Err(Fail::Syntax),
                }
            }
            _ => Err(Fail::Syntax),
        }
    }
}

// ---- evaluation ----
fn walk(node: &Node) -> Result<Num, Fail> {
    Ok(match node {
        Node::Num(n) => *n,
        Node::Name(name) => match name.as_str() {
            "pi" => Num::Float(std::f64::consts::PI),
            "e" => Num::Float(std::f64::consts::E),
            _ => return bad(ONLY),
        },
        Node::Pos(x) => walk(x)?,
        Node::Neg(x) => match walk(x)? {
            Num::Int(i) => i.checked_neg().map_or(Num::Float(-(i as f64)), Num::Int),
            Num::Float(f) => Num::Float(-f),
        },
        Node::Bin(op, l, r) => binary(op, walk(l)?, walk(r)?)?,
        Node::Call(name, args) => {
            let args = args.iter().map(walk).collect::<Result<Vec<_>, _>>()?;
            call(name, &args)?
        }
    })
}

fn binary(op: &str, l: Num, r: Num) -> Result<Num, Fail> {
    use Num::{Float, Int};
    let (x, y) = (l.float(), r.float());
    if matches!(op, "/" | "//" | "%") && y == 0.0 {
        return Err(Fail::Zero);
    }
    let exact = match (l, r) {
        (Int(a), Int(b)) => match op {
            "+" => a.checked_add(b),
            "-" => a.checked_sub(b),
            "*" => a.checked_mul(b),
            // Python floors: the quotient rounds down and the remainder takes the divisor's sign
            "//" => a.checked_div(b).map(|q| if a % b != 0 && (a < 0) != (b < 0) { q - 1 } else { q }),
            "%" => a.checked_rem(b).map(|m| if m != 0 && (m < 0) != (b < 0) { m + b } else { m }),
            "**" => {
                check_power(x, y)?;
                u32::try_from(b).ok().and_then(|b| a.checked_pow(b))
            }
            _ => None,
        },
        _ => None,
    };
    if let Some(n) = exact {
        return Ok(Int(n));
    }
    Ok(Float(match op {
        "+" => x + y,
        "-" => x - y,
        "*" => x * y,
        "/" => x / y,
        "//" => {
            ((x - x % y) / y - if x % y != 0.0 && (x % y < 0.0) != (y < 0.0) { 1.0 } else { 0.0 }).round()
        }
        "%" => {
            let m = x % y;
            if m != 0.0 && (m < 0.0) != (y < 0.0) { m + y } else { m }
        }
        _ => {
            check_power(x, y)?;
            if x == 0.0 && y < 0.0 {
                return Err(Fail::Zero);
            }
            if x < 0.0 && y.fract() != 0.0 {
                return bad("that has no real answer");
            }
            x.powf(y)
        }
    }))
}

/// Before computing: at most about 300 digits.
fn check_power(base: f64, exp: f64) -> Result<(), Fail> {
    if base != 0.0 && exp.abs() * base.abs().log10().abs() > 300.0 { bad(TOO_LARGE) } else { Ok(()) }
}

fn call(name: &str, args: &[Num]) -> Result<Num, Fail> {
    const COUNT: &str = "that function got the wrong number of values";
    let domain = |ok: bool, f: f64| if ok { Ok(Num::Float(f)) } else { bad("math domain error") };
    if matches!(name, "min" | "max") {
        let (first, rest) = args.split_first().ok_or(Fail::Bad(COUNT.into()))?;
        if rest.is_empty() {
            return bad(COUNT);
        }
        return Ok(rest.iter().fold(*first, |best, &n| {
            let better = if name == "min" { n.float() < best.float() } else { n.float() > best.float() };
            if better { n } else { best }
        }));
    }
    let (x, second) = match *args {
        [x] => (x, None),
        [x, y] if matches!(name, "log" | "ln" | "round") => (x, Some(y)),
        _ if matches!(
            name,
            "sqrt"
                | "sin"
                | "cos"
                | "tan"
                | "log"
                | "log10"
                | "ln"
                | "exp"
                | "abs"
                | "round"
                | "radians"
                | "degrees"
                | "floor"
                | "ceil"
        ) =>
        {
            return bad(COUNT);
        }
        _ => return bad(ONLY),
    };
    let f = x.float();
    match name {
        "sqrt" => domain(f >= 0.0, f.sqrt()),
        "sin" => domain(f.is_finite(), f.sin()),
        "cos" => domain(f.is_finite(), f.cos()),
        "tan" => domain(f.is_finite(), f.tan()),
        "log" | "ln" => match second.map(Num::float) {
            None => domain(f > 0.0, f.ln()),
            Some(1.0) => Err(Fail::Zero),
            Some(b) => domain(f > 0.0 && b > 0.0, f.ln() / b.ln()),
        },
        "log10" => domain(f > 0.0, f.log10()),
        "exp" if f.exp().is_infinite() => bad(TOO_LARGE),
        "exp" => Ok(Num::Float(f.exp())),
        "abs" => Ok(match x {
            Num::Int(i) => i.checked_abs().map_or(Num::Float(f.abs()), Num::Int),
            Num::Float(_) => Num::Float(f.abs()),
        }),
        "radians" => Ok(Num::Float(f.to_radians())),
        "degrees" => Ok(Num::Float(f.to_degrees())),
        "floor" => match x {
            Num::Int(_) => Ok(x),
            Num::Float(_) => Num::whole(f.floor()),
        },
        "ceil" => match x {
            Num::Int(_) => Ok(x),
            Num::Float(_) => Num::whole(f.ceil()),
        },
        "round" => match second {
            None => match x {
                Num::Int(_) => Ok(x),
                Num::Float(_) => Num::whole(f.round_ties_even()),
            },
            Some(Num::Float(_)) => bad("the number of places must be whole"),
            Some(Num::Int(places)) => round_to(x, places.clamp(-400, 400) as i32),
        },
        _ => bad(ONLY),
    }
}

fn round_to(x: Num, places: i32) -> Result<Num, Fail> {
    if matches!(x, Num::Int(_)) && places >= 0 {
        return Ok(x);
    }
    let f = x.float();
    let out = if places >= 0 {
        // the formatter rounds the exact binary value half to even, as Python does
        format!("{:.*}", places.min(330) as usize, f).parse().unwrap_or(f)
    } else {
        let step = 10f64.powi(-places);
        if step.is_finite() { (f / step).round_ties_even() * step } else { 0.0 }
    };
    match x {
        Num::Int(_) => Num::whole(out),
        Num::Float(_) => Ok(Num::Float(out)),
    }
}

/// Arithmetic only: numbers, operators and the functions above.
fn evaluate(expression: &str) -> Result<Num, Fail> {
    static NAMED: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("(?i)min|max|round|log").ok());
    static PLUS: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^(.+?)\s*([+-])\s*(\d+(?:\.\d+)?)\s*%\s*$").ok());
    static OF: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*%\s*of\b").ok());
    static BARE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)\s*%").ok());
    let (Some(named), Some(plus), Some(of), Some(bare)) =
        (NAMED.as_ref(), PLUS.as_ref(), OF.as_ref(), BARE.as_ref())
    else {
        return bad("the calculator is broken");
    };

    let mut text = expression.replace('^', "**").replace('×', "*").replace('÷', "/").replace('−', "-");
    if text.chars().count() > MAX_CHARS {
        return bad("that expression is too long");
    }
    if !named.is_match(&text) {
        // there a comma separates arguments; elsewhere it groups digits
        let c: Vec<char> = text.chars().collect();
        let digit = |i: Option<usize>| i.and_then(|i| c.get(i)).is_some_and(char::is_ascii_digit);
        text = c
            .iter()
            .enumerate()
            .filter(|&(i, &ch)| !(ch == ',' && digit(i.checked_sub(1)) && digit(Some(i + 1))))
            .map(|(_, &ch)| ch)
            .collect();
    }
    // "200 + 10%" means ten percent of the 200, as on any pocket calculator.
    text = plus.replace(&text, "(${1})*(1${2}${3}/100)").into_owned();
    text = of.replace_all(&text, "(${1}/100)*").into_owned();
    // "50%" is a half, but "7 % 3" stays a remainder
    let mut out = String::new();
    let mut done = 0;
    for found in bare.captures_iter(&text) {
        let (Some(whole), Some(number)) = (found.get(0), found.get(1)) else { continue };
        let after = text[whole.end()..].trim_start().chars().next();
        if after.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '(' | '.')) {
            continue;
        }
        out += &text[done..whole.start()];
        out += &format!("({}/100)", number.as_str());
        done = whole.end();
    }
    out += &text[done..];

    let mut parser = Parser { toks: tokens(out.trim())?.into_iter().peekable(), depth: 0 };
    let tree = parser.sum()?;
    match parser.toks.next() {
        None => {}
        Some(Tok::Op(",")) => return bad(ONLY),
        Some(_) => return Err(Fail::Syntax),
    }
    let result = walk(&tree)?;
    if !result.float().is_finite() {
        return bad(TOO_LARGE);
    }
    Ok(result)
}

// ---- units ----
/// (kind, size in the kind's base unit)
fn unit_size(unit: &str) -> Option<(u8, f64)> {
    Some(match unit {
        "mm" => (0, 0.001),
        "cm" => (0, 0.01),
        "m" => (0, 1.0),
        "km" => (0, 1000.0),
        "in" => (0, 0.0254),
        "ft" => (0, 0.3048),
        "yd" => (0, 0.9144),
        "mi" => (0, 1609.344),
        "nmi" => (0, 1852.0),
        "mg" => (1, 1e-6),
        "g" => (1, 0.001),
        "kg" => (1, 1.0),
        "tonne" => (1, 1000.0),
        "oz" => (1, 0.028349523125),
        "lb" => (1, 0.45359237),
        "st" => (1, 6.35029318),
        "ml" => (2, 0.001),
        "l" => (2, 1.0),
        "tsp" => (2, 0.00492892159375),
        "tbsp" => (2, 0.01478676478125),
        "cup" => (2, 0.2365882365),
        "floz" => (2, 0.0295735295625),
        "pint" => (2, 0.473176473),
        "gal" => (2, 3.785411784),
        "sqm" => (3, 1.0),
        "sqft" => (3, 0.09290304),
        "acre" => (3, 4046.8564224),
        "hectare" => (3, 10000.0),
        "cent" => (3, 40.468564224),
        "sqkm" => (3, 1e6),
        "sqmi" => (3, 2589988.110336),
        "m/s" => (4, 1.0),
        "km/h" => (4, 1.0 / 3.6),
        "mph" => (4, 0.44704),
        "knot" => (4, 1852.0 / 3600.0),
        "s" => (5, 1.0),
        "min" => (5, 60.0),
        "h" => (5, 3600.0),
        "day" => (5, 86400.0),
        "week" => (5, 604800.0),
        "b" => (6, 1.0),
        "kb" => (6, 1e3),
        "mb" => (6, 1e6),
        "gb" => (6, 1e9),
        "tb" => (6, 1e12),
        "j" => (7, 1.0),
        "kj" => (7, 1000.0),
        "cal" => (7, 4.184),
        "kcal" => (7, 4184.0),
        "wh" => (7, 3600.0),
        "kwh" => (7, 3.6e6),
        _ => return None,
    })
}

fn alias(unit: &str) -> &str {
    match unit {
        "inch" | "inches" => "in",
        "foot" | "feet" => "ft",
        "yard" => "yd",
        "mile" => "mi",
        "metre" | "meter" => "m",
        "centimetre" | "centimeter" => "cm",
        "millimetre" | "millimeter" => "mm",
        "kilometre" | "kilometer" => "km",
        "gram" => "g",
        "kilogram" | "kilo" => "kg",
        "pound" | "lbs" => "lb",
        "ounce" => "oz",
        "stone" => "st",
        "litre" | "liter" => "l",
        "millilitre" | "milliliter" => "ml",
        "gallon" => "gal",
        "teaspoon" => "tsp",
        "tablespoon" => "tbsp",
        "fl oz" => "floz",
        "kph" | "kmh" => "km/h",
        "second" | "sec" => "s",
        "minute" => "min",
        "hour" | "hr" => "h",
        "calorie" => "kcal",
        "celsius" => "c",
        "fahrenheit" => "f",
        "kelvin" => "k",
        "square foot" | "square feet" | "sq ft" | "ft2" => "sqft",
        "square metre" | "square meter" | "sq m" | "m2" => "sqm",
        "square km" => "sqkm",
        "square mile" => "sqmi",
        other => other,
    }
}

fn unit(name: &str) -> Result<String, Fail> {
    let u = name.trim().to_lowercase().replace('°', "");
    let u = u.trim();
    for candidate in [u, u.strip_suffix('s').unwrap_or(u)] {
        let found = alias(candidate);
        if unit_size(found).is_some() || matches!(found, "c" | "f" | "k") {
            return Ok(found.to_owned());
        }
    }
    bad(&format!("I do not know the unit '{name}'"))
}

fn convert(value: f64, src: &str, dst: &str) -> Result<f64, Fail> {
    let (a, b) = (unit(src)?, unit(dst)?);
    let temp = |u: &str| matches!(u, "c" | "f" | "k");
    if temp(&a) && temp(&b) {
        let kelvin = match a.as_str() {
            "c" => value + 273.15,
            "f" => (value - 32.0) * 5.0 / 9.0 + 273.15,
            _ => value,
        };
        return Ok(match b.as_str() {
            "c" => kelvin - 273.15,
            "f" => (kelvin - 273.15) * 9.0 / 5.0 + 32.0,
            _ => kelvin,
        });
    }
    match (unit_size(&a), unit_size(&b)) {
        (Some((k1, x)), Some((k2, y))) if k1 == k2 => Ok(value * x / y),
        _ => bad(&format!("{src} and {dst} do not measure the same thing")),
    }
}

// ---- formatting ----
fn group(n: i128) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Python's "%.6g" for a fraction below 1000 in size.
fn six_digits(n: f64) -> String {
    let trim = |s: String| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s }
    };
    let sci = format!("{n:.5e}");
    let Some((mantissa, exp)) = sci.split_once('e') else { return sci };
    let exp: i32 = exp.parse().unwrap_or(0);
    if exp < -4 {
        return format!("{}e-{:02}", trim(mantissa.into()), -exp);
    }
    trim(format!("{:.*}", (5 - exp).max(0) as usize, n))
}

fn show(n: Num) -> String {
    match n {
        Num::Int(i) => group(i),
        Num::Float(f) if f.abs() < 1e15 && f == f.trunc() => group(f as i128),
        // rounding to six digits can reach 1000, which Python still groups
        Num::Float(f) if f.abs() < 1000.0 => six_digits(f).replace("1000", "1,000"),
        Num::Float(f) => text::commas(f, 2),
    }
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::TestBed;
    use serde_json::json;

    fn call(expression: &str) -> String {
        TestBed::with(super::register).call("calculate", json!({"expression": expression}))
    }

    #[test]
    fn expressions() {
        for (e, want) in [
            ("2 + 2", "4"),
            ("200 + 10%", "220"),
            ("200 - 10%", "180"),
            ("18% of 2450", "441"),
            ("50%", "0.5"),
            ("(3+4)*sqrt(16)", "28"),
            ("2^10", "1,024"),
            ("1,200 × 3", "3,600"),
            ("10 ÷ 4", "2.5"),
            ("max(3, 7)", "7"),
            ("7 // 2", "3"),
            ("round(pi, 2)", "3.14"),
            ("1234567.891 * 1", "1,234,567.89"),
            ("999.9999999", "1,000"),
            ("0 - 999.9999999", "-1,000"),
            ("1.001", "1.001"),
            ("-7 // 2", "-4"),
            ("-7 % 3", "2"),
            ("7 % 3", "1"),
            ("-2^2", "-4"),
            ("2^-1", "0.5"),
            ("2^3^2", "512"),
            ("2^100", "1,267,650,600,228,229,401,496,703,205,376"),
            ("round(2.5)", "2"),
            ("round(2.675, 2)", "2.67"),
            ("1/3000000", "3.33333e-07"),
            ("floor(-1.5) + ceil(1.2)", "0"),
            ("log(8, 2)", "3"),
            ("MIN(1,200, 5)", "1"),
            ("0x10 + 1_000", "1,016"),
        ] {
            assert_eq!(call(e), format!("{e} = {want}"));
        }
    }

    #[test]
    fn refusals() {
        let long = format!("{}1", "1+".repeat(160));
        for (e, part) in [
            ("1/0", "divides by zero"),
            ("5 % 0", "divides by zero"),
            ("0^-1", "divides by zero"),
            ("9**9**9", "too large"),
            ("1e308*10", "too large"),
            ("1e999", "too large"),
            ("exp(1000)", "too large"),
            ("(-8)**0.5", "no real answer"),
            ("sqrt(-1)", "math domain error"),
            ("2 +", "could not read"),
            ("5!", "could not read"),
            ("__import__('os').system('true')", "only numbers"),
            ("(1).real", "only numbers"),
            ("'a'*3", "only numbers"),
            ("open(1)", "only numbers"),
            ("max(x=1)", "only numbers"),
            ("1, 2 + max", "only numbers"),
            (long.as_str(), "too long"),
        ] {
            let out = call(e);
            assert!(out.contains(part), "{e}: {out}");
        }
    }

    #[test]
    fn deep_nesting_is_a_sentence() {
        let (open, close) = ("(".repeat(149), ")".repeat(149));
        for e in [format!("{open}1{close}"), "-".repeat(299) + "1", "2^".repeat(99) + "2", "(".repeat(300)] {
            let out = call(&e);
            assert!(out.starts_with("I cannot work that out: that"), "{out}");
        }
        assert!(call(&format!("{}1{}", "(".repeat(90), ")".repeat(90))).ends_with("= 1"));
    }

    #[test]
    fn conversions() {
        let bed = TestBed::with(super::register);
        let go = |e: &str, a: &str, b: &str| {
            bed.call("calculate", json!({"expression": e, "from_unit": a, "to_unit": b}))
        };
        for (v, a, b, want) in [
            ("6", "feet", "cm", "6 feet = 182.88 cm"),
            ("1", "mile", "km", "1 mile = 1.60934 km"),
            ("100", "celsius", "fahrenheit", "100 celsius = 212 fahrenheit"),
            ("32", "°F", "C", "32 °F = 0 C"),
            ("0", "c", "kelvin", "0 c = 273.15 kelvin"),
            ("2", "hours", "minutes", "2 hours = 120 minutes"),
            ("1", "gb", "mb", "1 gb = 1,000 mb"),
            ("10% of 50", "kg", "lbs", "5 kg = 11.0231 lbs"),
        ] {
            assert_eq!(go(v, a, b), want);
        }
        assert!(go("1", "kg", "km").contains("do not measure the same thing"));
        assert!(go("1", "furlongs", "km").contains("do not know the unit 'furlongs'"));
    }
}
