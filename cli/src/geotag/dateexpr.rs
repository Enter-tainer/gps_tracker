//! Date filter expression parser/evaluator matching the syntax of `geotag` 0.2.0.
//!
//! Grammar (case-insensitive `and`/`or`, `and` binds tighter than `or`):
//! ```text
//! expr    := term ( 'or' term )*
//! term    := factor ( 'and' factor )*
//! factor  := '(' expr ')' | 'date' CMP literal
//! CMP     := '>' | '>=' | '<' | '<=' | '=' | '==' | '!='
//! literal := YYYYMMDD | YYYY-MM-DD | YYYY/MM/DD | ISO-8601 datetime | Unix seconds (9-11 digits)
//! ```

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, Utc};

use crate::error::{CliError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CmpOp {
    Gt,
    Ge,
    Lt,
    Le,
    Eq,
    Ne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LitKind {
    DayInt(i64),
    Timestamp(i64),
    /// `utc_micros = Some(..)` for offset-aware literals (already normalized to UTC);
    /// `None` for naive wall-clock literals (`micros` is the naive wall-clock value).
    DateTime {
        utc_micros: Option<i64>,
        micros: i64,
    },
}

#[derive(Debug, Clone)]
enum Node {
    Cmp { op: CmpOp, lit: LitKind },
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
}

#[derive(Debug, Clone)]
pub struct DateExpression {
    root: Node,
}

fn expr_err(msg: impl Into<String>) -> CliError {
    CliError::InvalidArgs(format!("Invalid date expression: {}", msg.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    LParen,
    RParen,
    Op(CmpOp),
    DateVar,
    And,
    Or,
    IsoDatetime,
    DateSep,
    Number,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
    col: usize,
}

fn describe(kind: TokenKind) -> &'static str {
    match kind {
        TokenKind::LParen => "LPAREN",
        TokenKind::RParen => "RPAREN",
        TokenKind::Op(_) => "OPERATOR",
        TokenKind::DateVar => "DATE_VAR",
        TokenKind::And => "LOGICAL_OP",
        TokenKind::Or => "LOGICAL_OP",
        TokenKind::IsoDatetime => "ISO_DATETIME_STR",
        TokenKind::DateSep => "DATE_STR_SEP",
        TokenKind::Number => "NUMBER_STR",
        TokenKind::Eof => "EOF",
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn digits_at(bytes: &[u8], pos: usize, n: usize) -> bool {
    pos.checked_add(n)
        .is_some_and(|end| end <= bytes.len() && bytes[pos..end].iter().all(|b| b.is_ascii_digit()))
}

fn starts_with_ci(bytes: &[u8], pos: usize, word: &[u8]) -> bool {
    pos + word.len() <= bytes.len()
        && bytes[pos..pos + word.len()]
            .iter()
            .zip(word.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
}

fn match_iso_datetime(bytes: &[u8], pos: usize) -> Option<usize> {
    // \d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?
    if !digits_at(bytes, pos, 4) {
        return None;
    }
    if bytes.get(pos + 4) != Some(&b'-') {
        return None;
    }
    if !digits_at(bytes, pos + 5, 2) {
        return None;
    }
    if bytes.get(pos + 7) != Some(&b'-') {
        return None;
    }
    if !digits_at(bytes, pos + 8, 2) {
        return None;
    }
    if bytes.get(pos + 10) != Some(&b'T') {
        return None;
    }
    if !digits_at(bytes, pos + 11, 2) {
        return None;
    }
    if bytes.get(pos + 13) != Some(&b':') {
        return None;
    }
    if !digits_at(bytes, pos + 14, 2) {
        return None;
    }
    if bytes.get(pos + 16) != Some(&b':') {
        return None;
    }
    if !digits_at(bytes, pos + 17, 2) {
        return None;
    }
    let mut end = pos + 19;
    if bytes.get(end) == Some(&b'.') {
        let mut e = end + 1;
        while e < bytes.len() && bytes[e].is_ascii_digit() {
            e += 1;
        }
        if e > end + 1 {
            end = e;
        }
    }
    match bytes.get(end) {
        Some(b'Z') => end += 1,
        Some(b'+') | Some(b'-')
            if end + 6 <= bytes.len()
                && digits_at(bytes, end + 1, 2)
                && bytes.get(end + 3) == Some(&b':')
                && digits_at(bytes, end + 4, 2) =>
        {
            end += 6;
        }
        _ => {}
    }
    Some(end)
}

fn match_date_sep(bytes: &[u8], pos: usize) -> Option<usize> {
    // \d{4}[-/]\d{1,2}[-/]\d{1,2}\b
    if !digits_at(bytes, pos, 4) {
        return None;
    }
    let sep1 = *bytes.get(pos + 4)?;
    if sep1 != b'-' && sep1 != b'/' {
        return None;
    }
    let month_start = pos + 5;
    let mut month_end = month_start;
    while month_end < bytes.len()
        && month_end < month_start + 2
        && bytes[month_end].is_ascii_digit()
    {
        month_end += 1;
    }
    if month_end == month_start {
        return None;
    }
    let sep2 = *bytes.get(month_end)?;
    if sep2 != b'-' && sep2 != b'/' {
        return None;
    }
    let day_start = month_end + 1;
    let mut day_end = day_start;
    while day_end < bytes.len() && day_end < day_start + 2 && bytes[day_end].is_ascii_digit() {
        day_end += 1;
    }
    if day_end == day_start {
        return None;
    }
    if day_end < bytes.len() && is_word_byte(bytes[day_end]) {
        return None;
    }
    Some(day_end)
}

fn tokenize(input: &str) -> Result<Vec<Token>> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' {
            pos += 1;
            continue;
        }
        let col = pos;
        match b {
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    text: "(".to_string(),
                    col,
                });
                pos += 1;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    text: ")".to_string(),
                    col,
                });
                pos += 1;
            }
            b'>' | b'<' | b'=' => {
                let (kind, len) = match (b, bytes.get(pos + 1)) {
                    (b'>', Some(b'=')) => (TokenKind::Op(CmpOp::Ge), 2),
                    (b'<', Some(b'=')) => (TokenKind::Op(CmpOp::Le), 2),
                    (b'=', Some(b'=')) => (TokenKind::Op(CmpOp::Eq), 2),
                    (b'>', _) => (TokenKind::Op(CmpOp::Gt), 1),
                    (b'<', _) => (TokenKind::Op(CmpOp::Lt), 1),
                    (b'=', _) => (TokenKind::Op(CmpOp::Eq), 1),
                    _ => unreachable!(),
                };
                tokens.push(Token {
                    kind,
                    text: input[col..col + len].to_string(),
                    col,
                });
                pos += len;
            }
            b'!' => {
                if bytes.get(pos + 1) == Some(&b'=') {
                    tokens.push(Token {
                        kind: TokenKind::Op(CmpOp::Ne),
                        text: "!=".to_string(),
                        col,
                    });
                    pos += 2;
                } else {
                    return Err(expr_err(format!(
                        "Unexpected character: '!' at column {col}"
                    )));
                }
            }
            b'0'..=b'9' => {
                if let Some(end) = match_iso_datetime(bytes, pos) {
                    tokens.push(Token {
                        kind: TokenKind::IsoDatetime,
                        text: input[col..end].to_string(),
                        col,
                    });
                    pos = end;
                    continue;
                }
                if let Some(end) = match_date_sep(bytes, pos) {
                    tokens.push(Token {
                        kind: TokenKind::DateSep,
                        text: input[col..end].to_string(),
                        col,
                    });
                    pos = end;
                    continue;
                }
                let mut end = pos;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end < bytes.len() && is_word_byte(bytes[end]) {
                    return Err(expr_err(format!(
                        "Unexpected character: '{}' at column {col}",
                        input[col..].chars().next().unwrap_or('?')
                    )));
                }
                tokens.push(Token {
                    kind: TokenKind::Number,
                    text: input[col..end].to_string(),
                    col,
                });
                pos = end;
            }
            _ => {
                if b.is_ascii_alphabetic() || b == b'_' {
                    if bytes[pos..].starts_with(b"date")
                        && (pos + 4 == bytes.len() || !is_word_byte(bytes[pos + 4]))
                    {
                        tokens.push(Token {
                            kind: TokenKind::DateVar,
                            text: "date".to_string(),
                            col,
                        });
                        pos += 4;
                        continue;
                    }
                    if starts_with_ci(bytes, pos, b"and")
                        && (pos + 3 == bytes.len() || !is_word_byte(bytes[pos + 3]))
                    {
                        tokens.push(Token {
                            kind: TokenKind::And,
                            text: "and".to_string(),
                            col,
                        });
                        pos += 3;
                        continue;
                    }
                    if starts_with_ci(bytes, pos, b"or")
                        && (pos + 2 == bytes.len() || !is_word_byte(bytes[pos + 2]))
                    {
                        tokens.push(Token {
                            kind: TokenKind::Or,
                            text: "or".to_string(),
                            col,
                        });
                        pos += 2;
                        continue;
                    }
                }
                return Err(expr_err(format!(
                    "Unexpected character: '{}' at column {col}",
                    input[col..].chars().next().unwrap_or('?')
                )));
            }
        }
    }

    tokens.push(Token {
        kind: TokenKind::Eof,
        text: String::new(),
        col: input.len(),
    });
    Ok(tokens)
}

fn parse_iso_literal(text: &str) -> Result<LitKind> {
    let b = text.as_bytes();
    if b.len() < 19 {
        return Err(expr_err(format!(
            "Invalid ISO 8601 datetime format: {text}"
        )));
    }
    let invalid = || expr_err(format!("Invalid ISO 8601 datetime format: {text}"));
    let year: i32 = text[0..4].parse().map_err(|_| invalid())?;
    let month: u32 = text[5..7].parse().map_err(|_| invalid())?;
    let day: u32 = text[8..10].parse().map_err(|_| invalid())?;
    let hour: u32 = text[11..13].parse().map_err(|_| invalid())?;
    let minute: u32 = text[14..16].parse().map_err(|_| invalid())?;
    let second: u32 = text[17..19].parse().map_err(|_| invalid())?;
    if !(1..=9999).contains(&year) {
        return Err(invalid());
    }
    let date = NaiveDate::from_ymd_opt(year, month, day).ok_or_else(invalid)?;
    let time = NaiveTime::from_hms_opt(hour, minute, second).ok_or_else(invalid)?;
    let ndt = NaiveDateTime::new(date, time);

    let mut idx = 19usize;
    let mut frac_micros = 0i64;
    if b.get(idx) == Some(&b'.') {
        idx += 1;
        let start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let digits = &b[start..idx];
        if digits.is_empty() {
            return Err(invalid());
        }
        for i in 0..6 {
            let d = digits.get(i).map(|c| (c - b'0') as i64).unwrap_or(0);
            frac_micros = frac_micros * 10 + d;
        }
    }

    let naive_micros = ndt
        .and_utc()
        .timestamp()
        .checked_mul(1_000_000)
        .and_then(|v| v.checked_add(frac_micros))
        .ok_or_else(invalid)?;

    let mut utc_micros = None;
    if idx < b.len() {
        if b[idx] == b'Z' {
            if idx + 1 != b.len() {
                return Err(invalid());
            }
            utc_micros = Some(naive_micros);
        } else if b[idx] == b'+' || b[idx] == b'-' {
            if idx + 6 != b.len() {
                return Err(invalid());
            }
            let sign: i64 = if b[idx] == b'-' { -1 } else { 1 };
            let oh: i64 = text[idx + 1..idx + 3].parse().map_err(|_| invalid())?;
            if b[idx + 3] != b':' {
                return Err(invalid());
            }
            let om: i64 = text[idx + 4..idx + 6].parse().map_err(|_| invalid())?;
            if oh > 23 || om > 59 {
                return Err(invalid());
            }
            let off_sec = sign * (oh * 3600 + om * 60);
            utc_micros = Some(naive_micros - off_sec * 1_000_000);
        } else {
            return Err(invalid());
        }
    }

    Ok(LitKind::DateTime {
        utc_micros,
        micros: naive_micros,
    })
}

fn parse_date_sep_literal(text: &str) -> Result<LitKind> {
    let invalid = || {
        expr_err(format!(
            "Invalid date format (YYYY-MM-DD or YYYY/MM/DD): {text}"
        ))
    };
    let b = text.as_bytes();
    if b.len() < 8 {
        return Err(invalid());
    }
    let year: i32 = text[0..4].parse().map_err(|_| invalid())?;
    if !(1..=9999).contains(&year) {
        return Err(invalid());
    }
    let rest = &text[5..];
    let sep_pos = rest.find(['-', '/']).ok_or_else(invalid)?;
    let month: u32 = rest[..sep_pos].parse().map_err(|_| invalid())?;
    let day: u32 = rest[sep_pos + 1..].parse().map_err(|_| invalid())?;
    NaiveDate::from_ymd_opt(year, month, day).ok_or_else(invalid)?;
    Ok(LitKind::DayInt(
        year as i64 * 10_000 + month as i64 * 100 + day as i64,
    ))
}

fn parse_number_literal(text: &str) -> Result<LitKind> {
    let num: i64 = text
        .parse()
        .map_err(|_| expr_err(format!("Invalid number for date/timestamp: {text}")))?;
    if text.len() == 8 {
        let year = num / 10_000;
        let month = (num / 100) % 100;
        let day = num % 100;
        if (1..=9999).contains(&year)
            && NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32).is_some()
        {
            return Ok(LitKind::DayInt(num));
        }
        return Err(expr_err(format!("Invalid YYYYMMDD date: {text}")));
    }
    if (9..=11).contains(&text.len()) {
        return Ok(LitKind::Timestamp(num));
    }
    Err(expr_err(format!(
        "Ambiguous number or unsupported timestamp format: {text}. Use YYYYMMDD, Unix timestamp (seconds), or full ISO datetime."
    )))
}

fn parse_literal(tok: &Token) -> Result<LitKind> {
    match tok.kind {
        TokenKind::IsoDatetime => parse_iso_literal(&tok.text),
        TokenKind::DateSep => parse_date_sep_literal(&tok.text),
        TokenKind::Number => parse_number_literal(&tok.text),
        _ => Err(expr_err(format!(
            "Expected a date/time literal, got {} ('{}')",
            describe(tok.kind),
            tok.text
        ))),
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn current(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn advance(&mut self) {
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn expect(&mut self, kind: TokenKind) -> Result<()> {
        if self.current().kind == kind {
            self.advance();
            Ok(())
        } else {
            Err(expr_err(format!(
                "Expected token {} but found {} ('{}') at column {}",
                describe(kind),
                describe(self.current().kind),
                self.current().text,
                self.current().col
            )))
        }
    }

    fn parse_factor(&mut self) -> Result<Node> {
        let tok = self.current().clone();
        match tok.kind {
            TokenKind::DateVar => {
                self.advance();
                let op = match self.current().kind {
                    TokenKind::Op(op) => op,
                    other => {
                        return Err(expr_err(format!(
                            "Expected operator after 'date', got {} ('{}')",
                            describe(other),
                            self.current().text
                        )))
                    }
                };
                self.advance();
                let lit_tok = self.current().clone();
                if !matches!(
                    lit_tok.kind,
                    TokenKind::Number | TokenKind::DateSep | TokenKind::IsoDatetime
                ) {
                    return Err(expr_err(format!(
                        "Expected a date/time literal, got {} ('{}')",
                        describe(lit_tok.kind),
                        lit_tok.text
                    )));
                }
                let lit = parse_literal(&lit_tok)?;
                self.advance();
                Ok(Node::Cmp { op, lit })
            }
            TokenKind::LParen => {
                self.advance();
                let node = self.parse_expression()?;
                self.expect(TokenKind::RParen)?;
                Ok(node)
            }
            other => Err(expr_err(format!(
                "Invalid factor: expected 'date' or '(', got {} ('{}') at column {}",
                describe(other),
                tok.text,
                tok.col
            ))),
        }
    }

    fn parse_term(&mut self) -> Result<Node> {
        let mut node = self.parse_factor()?;
        while self.current().kind == TokenKind::And {
            self.advance();
            let right = self.parse_factor()?;
            node = Node::And(Box::new(node), Box::new(right));
        }
        Ok(node)
    }

    fn parse_expression(&mut self) -> Result<Node> {
        let mut node = self.parse_term()?;
        while self.current().kind == TokenKind::Or {
            self.advance();
            let right = self.parse_term()?;
            node = Node::Or(Box::new(node), Box::new(right));
        }
        Ok(node)
    }

    fn parse(&mut self) -> Result<Node> {
        let ast = self.parse_expression()?;
        if self.current().kind != TokenKind::Eof {
            return Err(expr_err(format!(
                "Unexpected token '{}' at end of expression (column {})",
                self.current().text,
                self.current().col
            )));
        }
        Ok(ast)
    }
}

fn apply_cmp<T: Ord>(a: T, op: CmpOp, b: T) -> bool {
    match op {
        CmpOp::Gt => a > b,
        CmpOp::Ge => a >= b,
        CmpOp::Lt => a < b,
        CmpOp::Le => a <= b,
        CmpOp::Eq => a == b,
        CmpOp::Ne => a != b,
    }
}

fn local_day_int(utc_ms: i64, tz_offset_sec: i32) -> Option<i64> {
    let local_ms = utc_ms.checked_add(tz_offset_sec as i64 * 1000)?;
    let dt = DateTime::<Utc>::from_timestamp_millis(local_ms)?;
    Some(dt.year() as i64 * 10_000 + dt.month() as i64 * 100 + dt.day() as i64)
}

fn eval_node(node: &Node, utc_ms: i64, tz_offset_sec: i32) -> bool {
    match node {
        Node::And(left, right) => {
            eval_node(left, utc_ms, tz_offset_sec) && eval_node(right, utc_ms, tz_offset_sec)
        }
        Node::Or(left, right) => {
            eval_node(left, utc_ms, tz_offset_sec) || eval_node(right, utc_ms, tz_offset_sec)
        }
        Node::Cmp { op, lit } => match *lit {
            LitKind::DayInt(day) => match local_day_int(utc_ms, tz_offset_sec) {
                Some(file_day) => apply_cmp(file_day, *op, day),
                None => false,
            },
            LitKind::Timestamp(ts) => {
                let file_secs = utc_ms / 1000;
                apply_cmp(file_secs, *op, ts)
            }
            LitKind::DateTime { utc_micros, micros } => {
                let file_micros = match utc_micros {
                    Some(_) => utc_ms.saturating_mul(1000),
                    None => (utc_ms + tz_offset_sec as i64 * 1000).saturating_mul(1000),
                };
                let lit_micros = utc_micros.unwrap_or(micros);
                apply_cmp(file_micros, *op, lit_micros)
            }
        },
    }
}

impl DateExpression {
    pub fn parse(expr: &str) -> Result<Self> {
        let tokens = tokenize(expr)?;
        let mut parser = Parser::new(tokens);
        let root = parser.parse()?;
        Ok(Self { root })
    }

    /// Evaluate the expression for a photo captured at `utc_ms` UTC with the given local
    /// timezone offset (seconds east of UTC) used for calendar-day and naive-literal checks.
    pub fn evaluate_utc_ms(&self, utc_ms: i64, tz_offset_sec: i32) -> bool {
        eval_node(&self.root, utc_ms, tz_offset_sec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    fn eval(expr: &str, ms: i64, tz: i32) -> bool {
        DateExpression::parse(expr).unwrap().evaluate_utc_ms(ms, tz)
    }

    #[test]
    fn yyyymmdd_and_separated_dates() {
        let in_may = utc(2025, 5, 25, 0, 0, 0);
        assert!(eval("date > 20250101", in_may, 0));
        assert!(!eval("date > 20250101", utc(2024, 12, 31, 23, 59, 59), 0));

        let p = "date >= 2024-01-01 and date < 2025-01-01";
        assert!(eval(p, utc(2024, 6, 1, 12, 0, 0), 0));
        assert!(eval(p, utc(2024, 1, 1, 0, 0, 0), 0));
        assert!(eval(p, utc(2024, 12, 31, 23, 59, 59), 0));
        assert!(!eval(p, utc(2025, 1, 1, 0, 0, 0), 0));
        assert!(!eval(p, utc(2023, 12, 31, 23, 59, 59), 0));

        let p3 = "date != 2025/05/25 or date = 2026-01-01";
        assert!(!eval(p3, utc(2025, 5, 25, 12, 0, 0), 0));
        assert!(eval(p3, utc(2026, 1, 1, 0, 0, 0), 0));
        assert!(eval(p3, utc(2025, 1, 1, 0, 0, 0), 0));

        // Non zero-padded month/day accepted, mixed separators accepted.
        assert!(eval("date = 2025-5-3", utc(2025, 5, 3, 0, 0, 0), 0));
        assert!(eval("date = 2025/5/3", utc(2025, 5, 3, 23, 59, 59), 0));
        assert!(eval("date == 20250503", utc(2025, 5, 3, 8, 0, 0), 0));
        assert!(!eval("date == 20250502", utc(2025, 5, 3, 8, 0, 0), 0));
    }

    #[test]
    fn timezone_offset_affects_calendar_day() {
        // 2025-01-01 00:30 UTC is 2025-01-01 08:30 at +08:00 but 2024-12-31 23:30 at -01:00.
        let ms = utc(2025, 1, 1, 0, 30, 0);
        assert!(eval("date = 20250101", ms, 8 * 3600));
        assert!(eval("date = 20241231", ms, -3600));
        assert!(!eval("date = 20241231", ms, 8 * 3600));
    }

    #[test]
    fn nested_parens_and_precedence() {
        let p = "((date > 20240101 and date < 20241231) or (date = 20250101)) and date != 20240303";
        assert!(eval(p, utc(2024, 6, 1, 0, 0, 0), 0));
        assert!(eval(p, utc(2025, 1, 1, 12, 0, 0), 0));
        assert!(!eval(p, utc(2024, 3, 3, 0, 0, 0), 0));
        assert!(!eval(p, utc(2023, 12, 31, 0, 0, 0), 0));

        // and binds tighter than or
        let prec = "date = 20240601 or date = 20240602 and date = 20240603";
        assert!(eval(prec, utc(2024, 6, 1, 0, 0, 0), 0));
        assert!(!eval(prec, utc(2024, 6, 2, 0, 0, 0), 0));
        assert!(!eval(prec, utc(2024, 6, 3, 0, 0, 0), 0));

        let mixed = "date = 20250101 or (date > 20250101 and date < 20250110)";
        assert!(eval(mixed, utc(2025, 1, 1, 0, 0, 0), 0));
        assert!(eval(mixed, utc(2025, 1, 5, 0, 0, 0), 0));
        assert!(!eval(mixed, utc(2025, 1, 10, 0, 0, 0), 0));

        // case-insensitive logical operators
        let ci = "date >= 2024-06-01 AND date < 20240605 Or date = 20240701";
        assert!(eval(ci, utc(2024, 6, 4, 23, 59, 59), 0));
        assert!(!eval(ci, utc(2024, 6, 5, 0, 0, 0), 0));
        assert!(eval(ci, utc(2024, 7, 1, 0, 0, 0), 0));
    }

    #[test]
    fn iso_datetime_naive_and_aware() {
        let ms = utc(2025, 5, 25, 12, 30, 0);
        assert!(eval("date = 2025-05-25T12:30:00", ms, 0));
        assert!(!eval("date = 2025-05-25T12:30:01", ms, 0));

        // Naive literal compares against local wall-clock time.
        let utc_ms = utc(2025, 5, 25, 4, 30, 0);
        assert!(eval("date = 2025-05-25T12:30:00", utc_ms, 8 * 3600));
        assert!(!eval("date = 2025-05-25T12:30:00", utc_ms, 0));

        // Aware literal compares instants regardless of local offset.
        let utc_1230 = utc(2025, 5, 25, 12, 30, 0);
        assert!(eval("date = 2025-05-25T12:30:00Z", utc_1230, 0));
        assert!(eval("date = 2025-05-25T12:30:00Z", utc_1230, 8 * 3600));
        assert!(eval(
            "date = 2025-05-25T10:30:00-05:00",
            utc(2025, 5, 25, 15, 30, 0),
            0
        ));
        assert!(eval(
            "date = 2025-05-25T10:00:00+02:00",
            utc(2025, 5, 25, 8, 0, 0),
            0
        ));

        // Fractional seconds: file time is millisecond precision, literal can be finer.
        let with_ms = utc(2025, 6, 15, 4, 30, 45) + 243;
        assert!(eval("date = 2025-06-15T04:30:45.243Z", with_ms, 0));
        assert!(!eval("date = 2025-06-15T04:30:45.2435Z", with_ms, 0));
        assert!(eval("date < 2025-06-15T04:30:45.2435Z", with_ms, 0));
    }

    #[test]
    fn unix_timestamp_literals() {
        let ts = 1_704_067_200i64; // 2024-01-01T00:00:00Z
        assert!(eval("date > 1704067199", ts * 1000, 0));
        assert!(eval(&format!("date = {ts}"), ts * 1000, 8 * 3600));
        assert!(eval(&format!("date = {ts}"), ts * 1000 + 999, 0));
        assert!(!eval(&format!("date = {ts}"), (ts + 1) * 1000, 0));

        // 9 and 11 digit timestamps accepted; mixed with date literal.
        assert!(DateExpression::parse("date > 999999999").is_ok());
        assert!(DateExpression::parse("date > 99999999999").is_ok());
        let sept = utc(2024, 6, 1, 0, 0, 0) / 1000;
        assert!(eval(
            &format!("date >= {sept} and date < 2024-06-02"),
            utc(2024, 6, 1, 12, 0, 0),
            0
        ));
        assert!(!eval(
            &format!("date >= {sept} and date < 2024-06-02"),
            utc(2024, 6, 2, 0, 0, 0),
            0
        ));
    }

    #[test]
    fn rejects_invalid_expressions_and_literals() {
        for bad in [
            "date > 20250101 and",
            "date & 20250101",
            "date > 2025-13-01",
            "date > 2025-02-30",
            "date = 123",
            "(date > 20250101",
            "mydate > 20250101",
            "date = 12345678",
            "date = 123456789012",
            "date = 2025-05-25T12:30",
            "date > 20250101 extra",
            "",
            "date > 2025-05-25T12:30:00+25:00",
        ] {
            assert!(
                DateExpression::parse(bad).is_err(),
                "expected parse error for {bad:?}"
            );
        }
    }
}
