//! Обчислення `compatible_printers_condition` рушіїв (OrcaSlicer / Bambu Studio).
//!
//! Рушій розбирає умову через `PlaceholderParser::evaluate_boolean_expression` на
//! розгорнутій конфігурації активного принтера. Тут підтримано підмножину мови, яка
//! трапляється в профілях: `and`/`or`/`not`, дужки, порівняння чисел і рядків,
//! `=~ /re/` і `!~ /re/`, індекс `field[0]` масиву та літерали.
//!
//! Будь-який невідомий синтаксис, поле чи помилка типу повертають `None` — на відміну
//! від рушія, який при помилці вважає профіль сумісним.

use serde_json::Value as Json;

/// Обчислити булеву умову на розгорнутій (flatten) конфігурації принтера.
///
/// `None` — невідомий синтаксис, відсутнє поле, помилка типу або не булевий результат.
pub fn eval_condition(expr: &str, printer: &serde_json::Map<String, Json>) -> Option<bool> {
    let tokens = lex(expr).ok()?;
    let mut parser = Parser { tokens, pos: 0 };
    let parsed = parser.parse_or().ok()?;
    if parser.pos != parser.tokens.len() {
        return None;
    }
    eval_bool(&parsed, printer).ok()
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident(String),
    Number(f64),
    Str(String),
    Regex(String),
    Bool(bool),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Match,
    NotMatch,
    And,
    Or,
    Not,
    Minus,
    Plus,
}

fn lex(input: &str) -> Result<Vec<Token>, ()> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let next = chars.get(i + 1).copied();
        match c {
            '(' => {
                out.push(Token::LParen);
                i += 1;
            }
            ')' => {
                out.push(Token::RParen);
                i += 1;
            }
            '[' => {
                out.push(Token::LBracket);
                i += 1;
            }
            ']' => {
                out.push(Token::RBracket);
                i += 1;
            }
            '=' => match next {
                Some('=') => {
                    out.push(Token::Eq);
                    i += 2;
                }
                Some('~') => {
                    out.push(Token::Match);
                    i += 2;
                }
                _ => return Err(()),
            },
            '!' => match next {
                Some('=') => {
                    out.push(Token::Ne);
                    i += 2;
                }
                Some('~') => {
                    out.push(Token::NotMatch);
                    i += 2;
                }
                _ => {
                    out.push(Token::Not);
                    i += 1;
                }
            },
            '<' => match next {
                Some('=') => {
                    out.push(Token::Le);
                    i += 2;
                }
                Some('>') => {
                    out.push(Token::Ne);
                    i += 2;
                }
                _ => {
                    out.push(Token::Lt);
                    i += 1;
                }
            },
            '>' => match next {
                Some('=') => {
                    out.push(Token::Ge);
                    i += 2;
                }
                _ => {
                    out.push(Token::Gt);
                    i += 1;
                }
            },
            '&' if next == Some('&') => {
                out.push(Token::And);
                i += 2;
            }
            '|' if next == Some('|') => {
                out.push(Token::Or);
                i += 2;
            }
            '-' => {
                out.push(Token::Minus);
                i += 1;
            }
            '+' => {
                out.push(Token::Plus);
                i += 1;
            }
            '"' | '\'' => {
                let quote = c;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch == '\\' {
                        let Some(escaped) = chars.get(i + 1).copied() else {
                            return Err(());
                        };
                        s.push(match escaped {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            other => other,
                        });
                        i += 2;
                        continue;
                    }
                    s.push(ch);
                    i += 1;
                }
                if !closed {
                    return Err(());
                }
                out.push(Token::Str(s));
            }
            '/' => {
                i += 1;
                let mut pattern = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '/' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch == '\\' {
                        let Some(escaped) = chars.get(i + 1).copied() else {
                            return Err(());
                        };
                        if escaped == '/' {
                            pattern.push('/');
                        } else {
                            pattern.push('\\');
                            pattern.push(escaped);
                        }
                        i += 2;
                        continue;
                    }
                    pattern.push(ch);
                    i += 1;
                }
                if !closed {
                    return Err(());
                }
                out.push(Token::Regex(pattern));
            }
            c if c.is_ascii_digit() || (c == '.' && next.is_some_and(|n| n.is_ascii_digit())) => {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '.' {
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                    let mut j = i + 1;
                    if j < chars.len() && matches!(chars[j], '+' | '-') {
                        j += 1;
                    }
                    let digits_start = j;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > digits_start {
                        i = j;
                    }
                }
                let text: String = chars[start..i].iter().collect();
                let n: f64 = text.parse().map_err(|_| ())?;
                if !n.is_finite() {
                    return Err(());
                }
                out.push(Token::Number(n));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                out.push(match word.as_str() {
                    "and" => Token::And,
                    "or" => Token::Or,
                    "not" => Token::Not,
                    "true" => Token::Bool(true),
                    "false" => Token::Bool(false),
                    _ => Token::Ident(word),
                });
            }
            _ => return Err(()),
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug)]
enum CmpOp {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

#[derive(Debug)]
enum Expr {
    Bool(bool),
    Number(f64),
    Str(String),
    Field(String, Option<i64>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cmp(CmpOp, Box<Expr>, Box<Expr>),
    Matches {
        lhs: Box<Expr>,
        pattern: String,
        negate: bool,
    },
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_or(&mut self) -> Result<Expr, ()> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(&Token::Or) {
            self.next();
            let rhs = self.parse_and()?;
            lhs = Expr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Expr, ()> {
        let mut lhs = self.parse_equality()?;
        while self.peek() == Some(&Token::And) {
            self.next();
            let rhs = self.parse_equality()?;
            lhs = Expr::And(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_equality(&mut self) -> Result<Expr, ()> {
        let mut lhs = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Some(Token::Eq) => CmpOp::Eq,
                Some(Token::Ne) => CmpOp::Ne,
                Some(Token::Match) | Some(Token::NotMatch) => {
                    let negate = self.peek() == Some(&Token::NotMatch);
                    self.next();
                    let Some(Token::Regex(pattern)) = self.next() else {
                        return Err(());
                    };
                    lhs = Expr::Matches {
                        lhs: Box::new(lhs),
                        pattern,
                        negate,
                    };
                    continue;
                }
                _ => break,
            };
            self.next();
            let rhs = self.parse_relational()?;
            lhs = Expr::Cmp(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_relational(&mut self) -> Result<Expr, ()> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Lt) => CmpOp::Lt,
                Some(Token::Gt) => CmpOp::Gt,
                Some(Token::Le) => CmpOp::Le,
                Some(Token::Ge) => CmpOp::Ge,
                _ => break,
            };
            self.next();
            let rhs = self.parse_unary()?;
            lhs = Expr::Cmp(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, ()> {
        match self.peek() {
            Some(Token::Not) => {
                self.next();
                Ok(Expr::Not(Box::new(self.parse_unary()?)))
            }
            Some(Token::Minus) => {
                self.next();
                Ok(Expr::Neg(Box::new(self.parse_unary()?)))
            }
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, ()> {
        match self.next() {
            Some(Token::LParen) => {
                let inner = self.parse_or()?;
                if self.next() != Some(Token::RParen) {
                    return Err(());
                }
                Ok(inner)
            }
            Some(Token::Number(n)) => Ok(Expr::Number(n)),
            Some(Token::Str(s)) => Ok(Expr::Str(s)),
            Some(Token::Bool(b)) => Ok(Expr::Bool(b)),
            Some(Token::Ident(name)) => {
                let index = if self.peek() == Some(&Token::LBracket) {
                    self.next();
                    let negative = if self.peek() == Some(&Token::Minus) {
                        self.next();
                        true
                    } else {
                        false
                    };
                    let Some(Token::Number(n)) = self.next() else {
                        return Err(());
                    };
                    if !n.is_finite() || n.fract() != 0.0 {
                        return Err(());
                    }
                    if self.next() != Some(Token::RBracket) {
                        return Err(());
                    }
                    let idx = n as i64;
                    Some(if negative { -idx } else { idx })
                } else {
                    None
                };
                Ok(Expr::Field(name, index))
            }
            _ => Err(()),
        }
    }
}

#[derive(Clone, Debug)]
enum Value {
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<Value>),
}

fn decode(value: &Json) -> Result<Value, ()> {
    match value {
        Json::Bool(b) => Ok(Value::Bool(*b)),
        Json::Number(n) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .map(Value::Number)
            .ok_or(()),
        Json::String(s) => Ok(decode_string(s)),
        Json::Array(items) => items
            .iter()
            .map(decode)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        _ => Err(()),
    }
}

/// Рядки числових і булевих опцій у JSON-профілях рушія (`"0.4"`, `"1"`).
fn decode_string(s: &str) -> Value {
    match s {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        _ => match s.parse::<f64>() {
            Ok(n) if n.is_finite() => Value::Number(n),
            _ => Value::Str(s.to_owned()),
        },
    }
}

fn as_bool(value: Value) -> Result<bool, ()> {
    match value {
        Value::Bool(b) => Ok(b),
        // У JSON-профілях булеві опції рушія записані як `"1"`/`"0"`.
        Value::Number(0.0) => Ok(false),
        Value::Number(1.0) => Ok(true),
        _ => Err(()),
    }
}

/// Оцінити вираз у булевій позиції: числові літерали не є булевими, а поле з
/// `"0"`/`"1"` — це булева опція рушія.
fn eval_bool(expr: &Expr, printer: &serde_json::Map<String, Json>) -> Result<bool, ()> {
    if matches!(expr, Expr::Number(_) | Expr::Str(_)) {
        return Err(());
    }
    as_bool(eval(expr, printer)?)
}

fn to_text(value: &Value) -> Result<String, ()> {
    match value {
        Value::Bool(b) => Ok(if *b { "true" } else { "false" }.to_owned()),
        Value::Number(n) => Ok(format!("{n}")),
        Value::Str(s) => Ok(s.clone()),
        Value::Array(_) => Err(()),
    }
}

fn compare(op: CmpOp, lhs: &Value, rhs: &Value) -> Result<bool, ()> {
    match (lhs, rhs) {
        (Value::Number(a), Value::Number(b)) => Ok(match op {
            CmpOp::Eq => (a - b).abs() < 1e-8,
            CmpOp::Ne => (a - b).abs() >= 1e-8,
            CmpOp::Lt => a < b,
            CmpOp::Gt => a > b,
            CmpOp::Le => a <= b,
            CmpOp::Ge => a >= b,
        }),
        (Value::Bool(a), Value::Bool(b)) => match op {
            CmpOp::Eq => Ok(a == b),
            CmpOp::Ne => Ok(a != b),
            _ => Err(()),
        },
        (Value::Str(_), _) | (_, Value::Str(_)) => {
            let a = to_text(lhs)?;
            let b = to_text(rhs)?;
            Ok(match op {
                CmpOp::Eq => a == b,
                CmpOp::Ne => a != b,
                CmpOp::Lt => a < b,
                CmpOp::Gt => a > b,
                CmpOp::Le => a <= b,
                CmpOp::Ge => a >= b,
            })
        }
        _ => Err(()),
    }
}

fn eval(expr: &Expr, printer: &serde_json::Map<String, Json>) -> Result<Value, ()> {
    match expr {
        Expr::Bool(b) => Ok(Value::Bool(*b)),
        Expr::Number(n) => Ok(Value::Number(*n)),
        Expr::Str(s) => Ok(Value::Str(s.clone())),
        Expr::Field(name, index) => {
            let raw = printer.get(name).ok_or(())?;
            let value = decode(raw)?;
            let Some(index) = index else {
                return Ok(value);
            };
            let Value::Array(items) = value else {
                // Рушій ігнорує індекс скалярного поля (`store_variable_index`).
                return Ok(value);
            };
            if items.is_empty() {
                return Err(());
            }
            // Рушій при індексі поза межами бере елемент 0 (`PlaceholderParser`).
            let idx = if *index < 0 || *index as usize >= items.len() {
                0
            } else {
                *index as usize
            };
            Ok(items.into_iter().nth(idx).ok_or(())?)
        }
        Expr::Neg(inner) => match eval(inner, printer)? {
            Value::Number(n) => Ok(Value::Number(-n)),
            _ => Err(()),
        },
        Expr::Not(inner) => Ok(Value::Bool(!eval_bool(inner, printer)?)),
        Expr::And(lhs, rhs) => {
            // Рушій обчислює обидві частини без скорочення: помилка справа — це помилка.
            let a = eval_bool(lhs, printer)?;
            let b = eval_bool(rhs, printer)?;
            Ok(Value::Bool(a && b))
        }
        Expr::Or(lhs, rhs) => {
            let a = eval_bool(lhs, printer)?;
            let b = eval_bool(rhs, printer)?;
            Ok(Value::Bool(a || b))
        }
        Expr::Cmp(op, lhs, rhs) => {
            let a = eval(lhs, printer)?;
            let b = eval(rhs, printer)?;
            Ok(Value::Bool(compare(*op, &a, &b)?))
        }
        Expr::Matches {
            lhs,
            pattern,
            negate,
        } => {
            let Value::Str(subject) = eval(lhs, printer)? else {
                return Err(());
            };
            // Рушій: `boost::regex_match` (PlaceholderParser.cpp) — повний збіг, а крапка в
            // perl-синтаксисі boost типово ловить і перенос рядка. `printer_notes` багаторядкові,
            // тож без цього `.*PRINTER_MODEL_…` не спрацьовує ніколи.
            let re = regex::RegexBuilder::new(&format!(r"\A(?:{pattern})\z"))
                .dot_matches_new_line(true)
                .build()
                .map_err(|_| ())?;
            let matched = re.is_match(&subject);
            Ok(Value::Bool(if *negate { !matched } else { matched }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    /// Усі 41 унікальні умови з OrcaSlicer 2.4.2 (`tools/research/compat_count.py`).
    const CONDITIONS: [&str; 41] = [
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.25",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.3",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4 and single_extruder_multi_material",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.5",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.5 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.5 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.6",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.6 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.8 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.8 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.25",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.3",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.4",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.4 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.4 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.5",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.5 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.5 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.8 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.8 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.25",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.3",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.4",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.4 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.4 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.5",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.5 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.5 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.6 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.8 and printer_notes!~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/ and nozzle_diameter[0]==0.8 and printer_notes=~/.*HF_NOZZLE.*/",
        "printer_notes=~/.*PRINTER_VENDOR_PRUSA3D.*/ and printer_notes=~/.*PRINTER_MODEL_MK3.*/ and nozzle_diameter[0]==0.4",
    ];

    fn map(entries: &[(&str, Json)]) -> Map<String, Json> {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn a1() -> Map<String, Json> {
        map(&[
            (
                "printer_notes",
                Json::String("PRINTER_VENDOR_BAMBU;PRINTER_MODEL_BBL_A1".into()),
            ),
            ("nozzle_diameter", serde_json::json!(["0.4"])),
            ("single_extruder_multi_material", Json::String("1".into())),
        ])
    }

    fn my_klipper() -> Map<String, Json> {
        map(&[
            (
                "printer_notes",
                Json::String("PRINTER_VENDOR_CUSTOM;PRINTER_MODEL_KLIPPER".into()),
            ),
            ("nozzle_diameter", serde_json::json!(["0.4"])),
            ("single_extruder_multi_material", Json::String("1".into())),
        ])
    }


    #[test]
    fn regex_dot_spans_lines_like_boost() {
        let mut cfg = serde_json::Map::new();
        cfg.insert(
            "printer_notes".into(),
            Json::String("Keep keywords!\nPRINTER_MODEL_COREONE\nPG".into()),
        );
        let expr = "printer_notes=~/.*PRINTER_MODEL_COREONE[^_a-zA-Z0-9].*/";
        assert_eq!(eval_condition(expr, &cfg), Some(true));
        let expr = "printer_notes=~/.*PRINTER_MODEL_COREONE_L[^_a-zA-Z0-9].*/";
        assert_eq!(eval_condition(expr, &cfg), Some(false));
    }
    #[test]
    fn all_corpus_conditions_evaluate_on_both_printers() {
        for expr in CONDITIONS {
            assert!(
                eval_condition(expr, &a1()).is_some(),
                "A1 дав None на {expr}"
            );
            assert!(
                eval_condition(expr, &my_klipper()).is_some(),
                "MyKlipper дав None на {expr}"
            );
        }
    }

    #[test]
    fn expected_values() {
        let bbl = "printer_notes=~/.*PRINTER_VENDOR_BAMBU.*/";
        assert_eq!(eval_condition(bbl, &a1()), Some(true));
        assert_eq!(eval_condition(bbl, &my_klipper()), Some(false));

        assert_eq!(eval_condition("nozzle_diameter[0]==0.4", &a1()), Some(true));
        assert_eq!(eval_condition("nozzle_diameter[0]==0.6", &a1()), Some(false));
        assert_eq!(
            eval_condition("nozzle_diameter[0] == \"0.4\"", &a1()),
            Some(true)
        );
        assert_eq!(
            eval_condition("single_extruder_multi_material", &a1()),
            Some(true)
        );

        let expr = "printer_notes=~/.*MK4S.*/ and nozzle_diameter[0]==0.4";
        assert_eq!(eval_condition(expr, &a1()), Some(false));
        let map = map(&[
            ("printer_notes", Json::String("foo MK4S bar".into())),
            ("nozzle_diameter", Json::String("0.4".into())),
        ]);
        assert_eq!(eval_condition(expr, &map), Some(true));
    }

    #[test]
    fn operators_and_literals() {
        let p = map(&[
            ("nozzle_diameter", serde_json::json!(["0.4", "0.6"])),
            ("printer_notes", Json::String("MK4S".into())),
            ("flag", Json::Bool(true)),
        ]);
        assert_eq!(eval_condition("true", &p), Some(true));
        assert_eq!(eval_condition("false", &p), Some(false));
        assert_eq!(eval_condition("1 == 1.0", &p), Some(true));
        assert_eq!(eval_condition("1 != 2", &p), Some(true));
        assert_eq!(eval_condition("1 < 2", &p), Some(true));
        assert_eq!(eval_condition("2 > 1", &p), Some(true));
        assert_eq!(eval_condition("1 <= 1.0", &p), Some(true));
        assert_eq!(eval_condition("2 >= 3", &p), Some(false));
        assert_eq!(eval_condition("nozzle_diameter[1] == 0.6", &p), Some(true));
        assert_eq!(eval_condition("\"abc\" == \"abc\"", &p), Some(true));
        assert_eq!(eval_condition("not false", &p), Some(true));
        assert_eq!(eval_condition("not (1 == 2)", &p), Some(true));
        assert_eq!(eval_condition("false or true", &p), Some(true));
        assert_eq!(eval_condition("true and false", &p), Some(false));
        assert_eq!(eval_condition("printer_notes =~ /MK4S/", &p), Some(true));
        assert_eq!(eval_condition("printer_notes =~ /MK4/", &p), Some(false));
        assert_eq!(eval_condition("printer_notes !~ /MK4/", &p), Some(true));
        assert_eq!(eval_condition("flag and true", &p), Some(true));
    }

    #[test]
    fn unknown_field_syntax_or_type_is_none() {
        let p = a1();
        assert_eq!(eval_condition("missing_field == 1", &p), None);
        assert_eq!(eval_condition("true and missing_field", &p), None);
        assert_eq!(eval_condition("nozzle_diameter[0] ==", &p), None);
        assert_eq!(eval_condition("(nozzle_diameter[0] == 0.4", &p), None);
        assert_eq!(eval_condition("nozzle_diameter[0] =~ /0\\.4/", &p), None);
        assert_eq!(eval_condition("printer_notes =~ /[/", &p), None);
        assert_eq!(eval_condition("nozzle_diameter[0]", &p), None);
        assert_eq!(eval_condition("printer_notes", &p), None);
        assert_eq!(eval_condition("true == 1", &p), None);
        assert_eq!(eval_condition("", &p), None);
        assert_eq!(eval_condition("unknown_function(1)", &p), None);
        // Регулярка без закривного слеша.
        assert_eq!(eval_condition("printer_notes =~ /abc", &p), None);
        // Невідомий індекс: не число.
        assert_eq!(eval_condition("nozzle_diameter[x] == 0.4", &p), None);
    }
}
