//! Section 9.1 reference workloads (Rust library, standalone templates, and pure `CPython`).

use std::fmt::Write as _;

use crate::error::CrabinaryError;

use super::stats::SplitMix64;

/// Number of price levels maintained per side in the Section 9.1 order book workload.
pub const ORDER_BOOK_LEVELS: usize = 25;

/// Side of the 25-level limit order book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OrderSide {
    /// Buy side.
    Bid = 0,
    /// Sell side.
    Ask = 1,
}

/// Single integer price-and-quantity update applied to the Section 9.1 order book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderBookEvent {
    /// Side updated (`Bid` or `Ask`).
    pub side: OrderSide,
    /// Integer price level key.
    pub price: i64,
    /// Signed quantity delta (negative values reduce volume down to zero).
    pub qty_delta: i64,
}

/// Final state of the 25-level order book workload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderBookOutcome {
    /// Final bid quantities in level order.
    pub bid_qty: [i64; ORDER_BOOK_LEVELS],
    /// Final ask quantities in level order.
    pub ask_qty: [i64; ORDER_BOOK_LEVELS],
    /// Deterministic checksum combining prices and quantities across all 50 slots.
    pub checksum: i64,
}

/// Output produced by the Section 9.1 byte parser workload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteParserOutcome {
    /// Count of valid unsigned decimal fields parsed.
    pub valid_fields: u64,
    /// Count of `,` and `\n` separator bytes observed.
    pub separators: u64,
    /// Count of invalid fields recorded.
    pub invalid_count: u64,
    /// Sum of all valid parsed unsigned integers (modulo `2^64`).
    pub total: u64,
}

/// Output produced by the Section 9.1 iterator pipeline workload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IteratorOutcome {
    /// Number of input integers surviving the filter.
    pub count: u64,
    /// Sum of transformed surviving integers.
    pub sum: i64,
    /// Order-sensitive checksum of transformed surviving integers.
    pub checksum: i64,
}

/// Selector enumerating all three Section 9.1 execution workloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkloadKind {
    /// 25-level order book updates.
    OrderBook,
    /// Unsigned decimal byte parser with invalid-field tracking.
    ByteParser,
    /// Filtered range-conversion iterator pipeline.
    IteratorPipeline,
}

impl WorkloadKind {
    /// All Section 9.1 workloads in specification order.
    pub const ALL: [Self; 3] = [Self::OrderBook, Self::ByteParser, Self::IteratorPipeline];

    /// Stable identifier used in reports and temporary binary names.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OrderBook => "order_book",
            Self::ByteParser => "byte_parser",
            Self::IteratorPipeline => "iterator_pipeline",
        }
    }

    /// Standalone Rust 2024 source containing `fn main()` and `#[cfg(test)]` verification.
    #[must_use]
    pub const fn rust_source(self) -> &'static str {
        match self {
            Self::OrderBook => ORDER_BOOK_RUST_SOURCE,
            Self::ByteParser => BYTE_PARSER_RUST_SOURCE,
            Self::IteratorPipeline => ITERATOR_PIPELINE_RUST_SOURCE,
        }
    }

    /// Pure `CPython` source implementing the identical explicit-loop algorithm without extensions.
    #[must_use]
    pub const fn python_source(self) -> &'static str {
        match self {
            Self::OrderBook => ORDER_BOOK_PYTHON_SOURCE,
            Self::ByteParser => BYTE_PARSER_PYTHON_SOURCE,
            Self::IteratorPipeline => ITERATOR_PIPELINE_PYTHON_SOURCE,
        }
    }
}

/// Generates `count` deterministic order book events in safe shared integer range.
#[must_use]
pub fn generate_order_book_events(count: usize, seed: u64) -> Vec<OrderBookEvent> {
    let mut rng = SplitMix64::new(seed);
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        let side = if rng.next_u64() & 1 == 0 {
            OrderSide::Bid
        } else {
            OrderSide::Ask
        };
        let level = i64::try_from(rng.next_u64() % 25).unwrap_or(0);
        let price = if side == OrderSide::Bid {
            10_000 - level * 5
        } else {
            10_005 + level * 5
        };
        let raw_delta = i64::try_from(rng.next_u64() % 401).unwrap_or(0) - 120;
        events.push(OrderBookEvent {
            side,
            price,
            qty_delta: raw_delta,
        });
    }
    events
}

/// Formats order book events as newline-delimited `side price delta` lines for runtime stdin.
#[must_use]
pub fn format_order_book_events(events: &[OrderBookEvent]) -> String {
    let mut out = String::with_capacity(events.len() * 14);
    for ev in events {
        let _ = writeln!(out, "{} {} {}", ev.side as u8, ev.price, ev.qty_delta);
    }
    out
}

/// Parses newline-delimited `side price delta` lines generated by [`format_order_book_events`].
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] on malformed lines.
pub fn parse_order_book_events(text: &str) -> Result<Vec<OrderBookEvent>, CrabinaryError> {
    let mut events = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let side_str = parts.next().unwrap_or("");
        let price_str = parts.next().unwrap_or("");
        let delta_str = parts.next().unwrap_or("");
        let side = match side_str {
            "0" => OrderSide::Bid,
            "1" => OrderSide::Ask,
            _ => {
                return Err(CrabinaryError::InvalidInput {
                    context: "parse_order_book_events",
                    detail: format!("line {}: invalid side `{side_str}`", idx + 1),
                });
            }
        };
        let price = price_str
            .parse::<i64>()
            .map_err(|err| CrabinaryError::InvalidInput {
                context: "parse_order_book_events",
                detail: format!("line {}: invalid price: {err}", idx + 1),
            })?;
        let qty_delta = delta_str
            .parse::<i64>()
            .map_err(|err| CrabinaryError::InvalidInput {
                context: "parse_order_book_events",
                detail: format!("line {}: invalid qty delta: {err}", idx + 1),
            })?;
        events.push(OrderBookEvent {
            side,
            price,
            qty_delta,
        });
    }
    Ok(events)
}

fn apply_side_update(
    prices: &mut [i64; ORDER_BOOK_LEVELS],
    qtys: &mut [i64; ORDER_BOOK_LEVELS],
    price: i64,
    qty_delta: i64,
) -> Result<(), CrabinaryError> {
    let mut target = ORDER_BOOK_LEVELS;
    let mut idx = 0;
    while idx < ORDER_BOOK_LEVELS {
        if prices[idx] == price {
            target = idx;
            break;
        }
        if target == ORDER_BOOK_LEVELS && prices[idx] == 0 {
            target = idx;
        }
        idx += 1;
    }
    if target == ORDER_BOOK_LEVELS {
        return Ok(());
    }
    prices[target] = price;
    let updated =
        qtys[target]
            .checked_add(qty_delta)
            .ok_or_else(|| CrabinaryError::InvalidInput {
                context: "run_order_book",
                detail: format!("quantity overflow at price {price}"),
            })?;
    if updated <= 0 {
        qtys[target] = 0;
    } else {
        qtys[target] = updated;
    }
    Ok(())
}

/// Applies `events` to a fresh 25-level book with zero heap allocations and checked arithmetic.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] on signed 64-bit quantity overflow.
pub fn run_order_book(events: &[OrderBookEvent]) -> Result<OrderBookOutcome, CrabinaryError> {
    let mut bid_price = [0_i64; ORDER_BOOK_LEVELS];
    let mut bid_qty = [0_i64; ORDER_BOOK_LEVELS];
    let mut ask_price = [0_i64; ORDER_BOOK_LEVELS];
    let mut ask_qty = [0_i64; ORDER_BOOK_LEVELS];
    for i in 0..ORDER_BOOK_LEVELS {
        let offset = i64::try_from(i).unwrap_or(0) * 5;
        bid_price[i] = 10_000 - offset;
        ask_price[i] = 10_005 + offset;
    }

    for ev in events {
        match ev.side {
            OrderSide::Bid => {
                apply_side_update(&mut bid_price, &mut bid_qty, ev.price, ev.qty_delta)?;
            }
            OrderSide::Ask => {
                apply_side_update(&mut ask_price, &mut ask_qty, ev.price, ev.qty_delta)?;
            }
        }
    }

    let mut checksum = 0_i128;
    let modulus = 1_000_000_007_i128;
    for i in 0..ORDER_BOOK_LEVELS {
        let weight = i128::try_from(i + 1).unwrap_or(1);
        checksum =
            (checksum + i128::from(bid_qty[i]) * weight + i128::from(ask_qty[i]) * (weight + 25))
                .rem_euclid(modulus);
    }
    Ok(OrderBookOutcome {
        bid_qty,
        ask_qty,
        checksum: i64::try_from(checksum).unwrap_or(0),
    })
}

/// Formats an [`OrderBookOutcome`] identically to the standalone Rust and `CPython` templates.
#[must_use]
pub fn format_order_book_outcome(outcome: &OrderBookOutcome) -> String {
    let mut out = String::new();
    for (idx, qty) in outcome.bid_qty.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "{qty}");
    }
    out.push('|');
    for (idx, qty) in outcome.ask_qty.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "{qty}");
    }
    let _ = write!(out, "|{}", outcome.checksum);
    out
}

/// Generates deterministic comma- and newline-separated unsigned decimal bytes with invalid tokens.
#[must_use]
pub fn generate_byte_parser_input(records: usize, seed: u64) -> Vec<u8> {
    let mut rng = SplitMix64::new(seed);
    let mut out = String::with_capacity(records * 7);
    for i in 0..records {
        if i > 0 {
            out.push(if i % 16 == 0 { '\n' } else { ',' });
        }
        let roll = rng.next_u64() % 20;
        if roll == 0 {
            out.push_str("12x4");
        } else if roll == 1 {
            out.push_str("");
        } else {
            let value = rng.next_u64() % 1_000_000;
            let _ = write!(out, "{value}");
        }
    }
    out.into_bytes()
}

/// Parses unsigned decimal fields into `invalid_positions`, reusing its heap allocation.
pub fn run_byte_parser(input: &[u8], invalid_positions: &mut Vec<u32>) -> ByteParserOutcome {
    invalid_positions.clear();
    let mut valid_fields = 0_u64;
    let mut separators = 0_u64;
    let mut invalid_count = 0_u64;
    let mut total = 0_u64;
    let mut field_start = 0_usize;
    let mut idx = 0_usize;

    while idx <= input.len() {
        let at_end = idx == input.len();
        let is_sep = !at_end && matches!(input[idx], b',' | b'\n');
        if at_end || is_sep {
            if is_sep {
                separators += 1;
            }
            if !(at_end && input.is_empty()) {
                if let Some(value) = parse_decimal_field(&input[field_start..idx]) {
                    valid_fields += 1;
                    total = total.wrapping_add(value);
                } else {
                    invalid_count += 1;
                    if let Ok(pos) = u32::try_from(field_start) {
                        invalid_positions.push(pos);
                    }
                }
            }
            field_start = idx + 1;
        }
        idx += 1;
    }

    ByteParserOutcome {
        valid_fields,
        separators,
        invalid_count,
        total,
    }
}

fn parse_decimal_field(field: &[u8]) -> Option<u64> {
    if field.is_empty() {
        return None;
    }
    let mut acc = 0_u64;
    for &byte in field {
        if !byte.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(acc)
}

/// Formats a [`ByteParserOutcome`] and its invalid byte offsets identically to the templates.
#[must_use]
pub fn format_byte_parser_outcome(
    outcome: &ByteParserOutcome,
    invalid_positions: &[u32],
) -> String {
    let mut out = format!(
        "{}|{}|{}|{}|",
        outcome.valid_fields, outcome.separators, outcome.invalid_count, outcome.total
    );
    for (idx, pos) in invalid_positions.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "{pos}");
    }
    out
}

/// Generates `count` deterministic signed integers within the shared `i64`/`CPython` range.
#[must_use]
pub fn generate_iterator_input(count: usize, seed: u64) -> Vec<i64> {
    let mut rng = SplitMix64::new(seed);
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        let raw = i64::try_from(rng.next_u64() % 2_000_000).unwrap_or(0) - 1_000_000;
        values.push(raw);
    }
    values
}

/// Formats signed integers one per line for runtime stdin.
#[must_use]
pub fn format_iterator_input(values: &[i64]) -> String {
    let mut out = String::with_capacity(values.len() * 8);
    for value in values {
        let _ = writeln!(out, "{value}");
    }
    out
}

/// Parses signed integers generated by [`format_iterator_input`].
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] on non-integer lines.
pub fn parse_iterator_input(text: &str) -> Result<Vec<i64>, CrabinaryError> {
    let mut values = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = trimmed
            .parse::<i64>()
            .map_err(|err| CrabinaryError::InvalidInput {
                context: "parse_iterator_input",
                detail: format!("line {}: {err}", idx + 1),
            })?;
        values.push(value);
    }
    Ok(values)
}

#[inline]
fn rem_euclid_3(value: i64) -> i64 {
    value.rem_euclid(3)
}

/// Executes the Section 9.1 iterator filter-and-map pipeline with zero heap allocations.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] if transformation or summation overflows `i64`.
pub fn run_iterator_pipeline(values: &[i64]) -> Result<IteratorOutcome, CrabinaryError> {
    let mut count = 0_u64;
    let mut sum = 0_i64;
    let mut checksum = 0_i128;
    let modulus = 1_000_000_007_i128;

    let mapped = values
        .iter()
        .copied()
        .filter(|&x| rem_euclid_3(x) != 0 && x >= -500_000)
        .map(|x| {
            x.checked_add(17)
                .and_then(|v| v.checked_mul(2))
                .and_then(|v| v.checked_sub(5))
        });

    for item in mapped {
        let value = item.ok_or_else(|| CrabinaryError::InvalidInput {
            context: "run_iterator_pipeline",
            detail: "iterator range conversion overflow".to_owned(),
        })?;
        count += 1;
        sum = sum
            .checked_add(value)
            .ok_or_else(|| CrabinaryError::InvalidInput {
                context: "run_iterator_pipeline",
                detail: "iterator sum overflow".to_owned(),
            })?;
        let idx = i128::from(count);
        checksum = (checksum + i128::from(value) * (idx % 97 + 1)).rem_euclid(modulus);
    }

    Ok(IteratorOutcome {
        count,
        sum,
        checksum: i64::try_from(checksum).unwrap_or(0),
    })
}

/// Formats an [`IteratorOutcome`] identically to the standalone Rust and `CPython` templates.
#[must_use]
pub fn format_iterator_outcome(outcome: &IteratorOutcome) -> String {
    format!("{}|{}|{}", outcome.count, outcome.sum, outcome.checksum)
}

/// Standalone Rust 2024 source for the 25-level order book workload (`SPEC.md` 9.1).
pub const ORDER_BOOK_RUST_SOURCE: &str = r#"use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::time::Instant;

const LEVELS: usize = 25;

#[derive(Clone, Copy)]
struct Event {
    side: u8,
    price: i64,
    qty_delta: i64,
}

fn parse(text: &str) -> Vec<Event> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let side: u8 = parts.next().expect("side").parse().expect("u8");
        let price: i64 = parts.next().expect("price").parse().expect("i64");
        let qty_delta: i64 = parts.next().expect("delta").parse().expect("i64");
        out.push(Event { side, price, qty_delta });
    }
    out
}

fn apply(prices: &mut [i64; LEVELS], qtys: &mut [i64; LEVELS], price: i64, delta: i64) {
    let mut target = LEVELS;
    let mut idx = 0;
    while idx < LEVELS {
        if prices[idx] == price {
            target = idx;
            break;
        }
        if target == LEVELS && prices[idx] == 0 {
            target = idx;
        }
        idx += 1;
    }
    if target == LEVELS {
        return;
    }
    prices[target] = price;
    let updated = qtys[target] + delta;
    if updated <= 0 {
        qtys[target] = 0;
    } else {
        qtys[target] = updated;
    }
}

fn execute(events: &[Event]) -> ([i64; LEVELS], [i64; LEVELS], i64) {
    let mut bid_p = [0_i64; LEVELS];
    let mut bid_q = [0_i64; LEVELS];
    let mut ask_p = [0_i64; LEVELS];
    let mut ask_q = [0_i64; LEVELS];
    for i in 0..LEVELS {
        let off = (i as i64) * 5;
        bid_p[i] = 10_000 - off;
        ask_p[i] = 10_005 + off;
    }
    for ev in events {
        if ev.side == 0 {
            apply(&mut bid_p, &mut bid_q, ev.price, ev.qty_delta);
        } else {
            apply(&mut ask_p, &mut ask_q, ev.price, ev.qty_delta);
        }
    }
    let mut checksum = 0_i128;
    for i in 0..LEVELS {
        let w = (i + 1) as i128;
        checksum = (checksum + i128::from(bid_q[i]) * w + i128::from(ask_q[i]) * (w + 25))
            .rem_euclid(1_000_000_007);
    }
    (bid_q, ask_q, checksum as i64)
}

fn format_out(bq: &[i64; LEVELS], aq: &[i64; LEVELS], cs: i64) -> String {
    let mut s = String::new();
    for (i, q) in bq.iter().enumerate() {
        if i > 0 { s.push(','); }
        let _ = write!(s, "{q}");
    }
    s.push('|');
    for (i, q) in aq.iter().enumerate() {
        if i > 0 { s.push(','); }
        let _ = write!(s, "{q}");
    }
    let _ = write!(s, "|{cs}");
    s
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--overflow") {
        let _ = execute(&[
            Event { side: 0, price: 10_000, qty_delta: i64::MAX },
            Event { side: 0, price: 10_000, qty_delta: 1 },
        ]);
        return;
    }
    let text = if let Some(path) = args.first() {
        fs::read_to_string(path).expect("read input")
    } else {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf).expect("stdin");
        buf
    };
    let events = parse(&text);
    let start = Instant::now();
    let (bq, aq, cs) = execute(&events);
    let elapsed_ns = start.elapsed().as_nanos();
    println!("{}|{elapsed_ns}", format_out(&bq, &aq, cs));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_book_smoke_and_env_input() {
        let text = env::var("WORKLOAD_INPUT")
            .map(|p| fs::read_to_string(p).expect("read input"))
            .unwrap_or_else(|_| "0 10000 10\n1 10005 7\n0 10000 -4\n".to_owned());
        let events = parse(&text);
        let start = Instant::now();
        let (bq, aq, cs) = execute(&events);
        let elapsed_ns = start.elapsed().as_nanos();
        println!("{}|{elapsed_ns}", format_out(&bq, &aq, cs));
        if env::var("WORKLOAD_INPUT").is_err() {
            assert_eq!(bq[0], 6);
            assert_eq!(aq[0], 7);
        }
    }

    #[test]
    #[should_panic]
    fn order_book_quantity_overflow_panics_in_checked_build() {
        let _ = execute(&[
            Event { side: 0, price: 10_000, qty_delta: i64::MAX },
            Event { side: 0, price: 10_000, qty_delta: 1 },
        ]);
    }
}
"#;

/// Pure `CPython` source for the 25-level order book workload (`SPEC.md` 9.1).
pub const ORDER_BOOK_PYTHON_SOURCE: &str = r#"import sys, time

LEVELS = 25
MOD = 1_000_000_007
I64_MAX = (1 << 63) - 1
I64_MIN = -(1 << 63)

def apply(prices, qtys, price, delta):
    target = LEVELS
    idx = 0
    while idx < LEVELS:
        if prices[idx] == price:
            target = idx
            break
        if target == LEVELS and prices[idx] == 0:
            target = idx
        idx += 1
    if target == LEVELS:
        return
    prices[target] = price
    updated = qtys[target] + delta
    if updated > I64_MAX or updated < I64_MIN:
        raise OverflowError("i64 quantity overflow")
    if updated <= 0:
        qtys[target] = 0
    else:
        qtys[target] = updated

def main():
    text = open(sys.argv[1], "r", encoding="utf-8").read() if len(sys.argv) > 1 else sys.stdin.read()
    events = []
    for line in text.splitlines():
        s = line.strip()
        if not s:
            continue
        a, b, c = s.split()
        events.append((int(a), int(b), int(c)))
    t0 = time.perf_counter_ns()
    bid_p = [10_000 - i * 5 for i in range(LEVELS)]
    bid_q = [0] * LEVELS
    ask_p = [10_005 + i * 5 for i in range(LEVELS)]
    ask_q = [0] * LEVELS
    for side, price, delta in events:
        if side == 0:
            apply(bid_p, bid_q, price, delta)
        else:
            apply(ask_p, ask_q, price, delta)
    cs = 0
    for i in range(LEVELS):
        w = i + 1
        cs = (cs + bid_q[i] * w + ask_q[i] * (w + 25)) % MOD
    elapsed = time.perf_counter_ns() - t0
    b_str = ",".join(str(x) for x in bid_q)
    a_str = ",".join(str(x) for x in ask_q)
    print(f"{b_str}|{a_str}|{cs}|{elapsed}")

if __name__ == "__main__":
    main()
"#;

/// Standalone Rust 2024 source for the unsigned decimal byte parser workload (`SPEC.md` 9.1).
pub const BYTE_PARSER_RUST_SOURCE: &str = r#"use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::time::Instant;

fn parse_field(field: &[u8]) -> Option<u64> {
    if field.is_empty() {
        return None;
    }
    let mut acc = 0_u64;
    for &b in field {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(acc)
}

fn execute(input: &[u8], invalid: &mut Vec<u32>) -> (u64, u64, u64, u64) {
    invalid.clear();
    let mut valid = 0_u64;
    let mut seps = 0_u64;
    let mut bad = 0_u64;
    let mut total = 0_u64;
    let mut start = 0_usize;
    let mut idx = 0_usize;
    while idx <= input.len() {
        let at_end = idx == input.len();
        let is_sep = !at_end && (input[idx] == b',' || input[idx] == b'\n');
        if at_end || is_sep {
            if is_sep {
                seps += 1;
            }
            if !(at_end && input.is_empty()) {
                match parse_field(&input[start..idx]) {
                    Some(v) => {
                        valid += 1;
                        total = total.wrapping_add(v);
                    }
                    None => {
                        bad += 1;
                        invalid.push(start as u32);
                    }
                }
            }
            start = idx + 1;
        }
        idx += 1;
    }
    (valid, seps, bad, total)
}

fn format_out(res: (u64, u64, u64, u64), invalid: &[u32]) -> String {
    let mut s = format!("{}|{}|{}|{}|", res.0, res.1, res.2, res.3);
    for (i, p) in invalid.iter().enumerate() {
        if i > 0 { s.push(','); }
        let _ = write!(s, "{p}");
    }
    s
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--oob") {
        let data = [1_u8, 2, 3];
        let idx = env::var("OOB_INDEX").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
        println!("{}", data[idx]);
        return;
    }
    let data = if let Some(path) = args.first() {
        fs::read(path).expect("read input")
    } else {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf).expect("stdin");
        buf
    };
    let mut invalid = Vec::with_capacity(data.len() / 8 + 16);
    let t0 = Instant::now();
    let res = execute(&data, &mut invalid);
    let elapsed = t0.elapsed().as_nanos();
    println!("{}|{elapsed}", format_out(res, &invalid));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_parser_smoke_and_env_input() {
        let data = env::var("WORKLOAD_INPUT")
            .map(|p| fs::read(p).expect("read input"))
            .unwrap_or_else(|_| b"10,20,bad,\n30".to_vec());
        let mut invalid = Vec::new();
        let t0 = Instant::now();
        let res = execute(&data, &mut invalid);
        let elapsed = t0.elapsed().as_nanos();
        println!("{}|{elapsed}", format_out(res, &invalid));
        if env::var("WORKLOAD_INPUT").is_err() {
            assert_eq!(res, (3, 4, 2, 60));
            assert_eq!(invalid, vec![6, 10]);
        }
    }

    #[test]
    #[should_panic]
    fn byte_parser_oob_panics() {
        let data = [1_u8, 2, 3];
        let idx = std::hint::black_box(5);
        let _ = data[idx];
    }
}
"#;

/// Pure `CPython` source for the unsigned decimal byte parser workload (`SPEC.md` 9.1).
pub const BYTE_PARSER_PYTHON_SOURCE: &str = r#"import sys, time

U64_MASK = (1 << 64) - 1

def parse_field(data, start, end):
    if start == end:
        return None
    acc = 0
    i = start
    while i < end:
        b = data[i]
        if b < 48 or b > 57:
            return None
        acc = acc * 10 + (b - 48)
        if acc > U64_MASK:
            return None
        i += 1
    return acc

def main():
    data = open(sys.argv[1], "rb").read() if len(sys.argv) > 1 else sys.stdin.buffer.read()
    t0 = time.perf_counter_ns()
    valid = 0
    seps = 0
    bad = 0
    total = 0
    invalid = []
    start = 0
    n = len(data)
    idx = 0
    while idx <= n:
        at_end = idx == n
        is_sep = (not at_end) and (data[idx] == 44 or data[idx] == 10)
        if at_end or is_sep:
            if is_sep:
                seps += 1
            if not (at_end and n == 0):
                val = parse_field(data, start, idx)
                if val is not None:
                    valid += 1
                    total = (total + val) & U64_MASK
                else:
                    bad += 1
                    invalid.append(start)
            start = idx + 1
        idx += 1
    elapsed = time.perf_counter_ns() - t0
    pos_str = ",".join(str(p) for p in invalid)
    print(f"{valid}|{seps}|{bad}|{total}|{pos_str}|{elapsed}")

if __name__ == "__main__":
    main()
"#;

/// Standalone Rust 2024 source for the iterator pipeline workload (`SPEC.md` 9.1).
pub const ITERATOR_PIPELINE_RUST_SOURCE: &str = r#"use std::env;
use std::fs;
use std::io::{self, Read};
use std::time::Instant;

fn execute(values: &[i64]) -> (u64, i64, i64) {
    let mut count = 0_u64;
    let mut sum = 0_i64;
    let mut checksum = 0_i128;
    let modulus = 1_000_000_007_i128;
    for v in values
        .iter()
        .copied()
        .filter(|&x| x.rem_euclid(3) != 0 && x >= -500_000)
        .map(|x| (x + 17) * 2 - 5)
    {
        count += 1;
        sum += v;
        let idx = i128::from(count);
        checksum = (checksum + i128::from(v) * (idx % 97 + 1)).rem_euclid(modulus);
    }
    (count, sum, checksum as i64)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--overflow") {
        let _ = execute(&[i64::MAX]);
        return;
    }
    let text = if let Some(path) = args.first() {
        fs::read_to_string(path).expect("read input")
    } else {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf).expect("stdin");
        buf
    };
    let values: Vec<i64> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse().expect("i64"))
        .collect();
    let t0 = Instant::now();
    let (count, sum, cs) = execute(&values);
    let elapsed = t0.elapsed().as_nanos();
    println!("{count}|{sum}|{cs}|{elapsed}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iterator_pipeline_smoke_and_env_input() {
        let text = env::var("WORKLOAD_INPUT")
            .map(|p| fs::read_to_string(p).expect("read input"))
            .unwrap_or_else(|_| "1\n3\n4\n-600000\n".to_owned());
        let values: Vec<i64> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.trim().parse().expect("i64"))
            .collect();
        let t0 = Instant::now();
        let (count, sum, cs) = execute(&values);
        let elapsed = t0.elapsed().as_nanos();
        println!("{count}|{sum}|{cs}|{elapsed}");
        if env::var("WORKLOAD_INPUT").is_err() {
            assert_eq!(count, 2);
            assert_eq!(sum, 31 + 37);
        }
    }

    #[test]
    #[should_panic]
    fn iterator_pipeline_overflow_panics() {
        let _ = execute(&[i64::MAX]);
    }
}
"#;

/// Pure `CPython` source for the iterator pipeline workload (`SPEC.md` 9.1).
pub const ITERATOR_PIPELINE_PYTHON_SOURCE: &str = r#"import sys, time

MOD = 1_000_000_007
I64_MAX = (1 << 63) - 1
I64_MIN = -(1 << 63)

def main() -> None:
    text = open(sys.argv[1], "r", encoding="utf-8").read() if len(sys.argv) > 1 else sys.stdin.read()
    values = [int(line.strip()) for line in text.splitlines() if line.strip()]
    t0 = time.perf_counter_ns()
    count = 0
    total = 0
    checksum = 0
    for x in values:
        if x % 3 != 0 and x >= -500_000:
            # The filter rules out underflow. Subtraction can hide an overflowing product.
            product = (x + 17) * 2
            if product > I64_MAX:
                raise OverflowError("i64 transform overflow")
            v = product - 5
            count += 1
            total += v
            if total > I64_MAX or total < I64_MIN:
                raise OverflowError("i64 sum overflow")
            checksum = (checksum + v * (count % 97 + 1)) % MOD
    elapsed = time.perf_counter_ns() - t0
    print(f"{count}|{total}|{checksum}|{elapsed}")

if __name__ == "__main__":
    main()
"#;

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::process::{Command, Output, Stdio};

    use super::*;

    fn workload_output(command: &mut Command, stdin_bytes: &[u8]) -> Output {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin_bytes).unwrap();
        child.wait_with_output().unwrap()
    }

    fn python_output(source: &str, stdin_bytes: &[u8]) -> Output {
        workload_output(Command::new("python3").args(["-c", source]), stdin_bytes)
    }

    fn oracle_payload(name: &str, output: Output) -> String {
        assert!(
            output.status.success(),
            "{name} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let line = String::from_utf8(output.stdout).unwrap();
        let trimmed = line.trim();
        let (payload, _elapsed) = trimmed.rsplit_once('|').unwrap();
        payload.to_owned()
    }

    fn run_python_oracle(source: &str, stdin_bytes: &[u8]) -> String {
        oracle_payload("python3", python_output(source, stdin_bytes))
    }

    /// Property: 25-level order book produces identical level quantities and checksum to `CPython` and rejects `i64` overflow.
    /// Seam: [`run_order_book`], [`format_order_book_events`], and [`parse_order_book_events`].
    /// Oracle: independent pure-`CPython` execution over the exact same runtime event stream.
    /// Fault: divergent book state or silent integer wrap invalidating `SPEC.md` Section 9.1 `R1`/`R5`.
    /// Probe: changing `checked_add` to `wrapping_add` passes `i64::MAX + 1` instead of returning `Err`.
    #[test]
    fn order_book_matches_pure_cpython_and_detects_overflow() {
        let events = generate_order_book_events(500, 7);
        let encoded = format_order_book_events(&events);
        let reparsed = parse_order_book_events(&encoded).unwrap();
        assert_eq!(reparsed, events);
        let rust_out = format_order_book_outcome(&run_order_book(&events).unwrap());
        let py_out = run_python_oracle(WorkloadKind::OrderBook.python_source(), encoded.as_bytes());
        assert_eq!(rust_out, py_out);

        let overflow = run_order_book(&[
            OrderBookEvent {
                side: OrderSide::Bid,
                price: 10_000,
                qty_delta: i64::MAX,
            },
            OrderBookEvent {
                side: OrderSide::Bid,
                price: 10_000,
                qty_delta: 1,
            },
        ]);
        assert!(overflow.is_err());
    }

    /// Property: byte parser matches `CPython` on valid counts, separators, invalid offsets, and total without reallocating.
    /// Seam: [`run_byte_parser`] and [`format_byte_parser_outcome`].
    /// Oracle: independent pure-`CPython` execution over the identical raw byte stream.
    /// Fault: misreported invalid-field positions or hidden allocation during repeated runs.
    /// Probe: dropping `b'\n'` from `is_sep` changes separator counts relative to `CPython`.
    #[test]
    fn byte_parser_matches_pure_cpython_and_reuses_buffer() {
        let input = generate_byte_parser_input(200, 19);
        let mut invalid = Vec::with_capacity(64);
        let cap = invalid.capacity();
        let outcome = run_byte_parser(&input, &mut invalid);
        assert!(outcome.invalid_count > 0);
        assert_eq!(invalid.capacity(), cap);
        let rust_out = format_byte_parser_outcome(&outcome, &invalid);
        let py_out = run_python_oracle(WorkloadKind::ByteParser.python_source(), &input);
        assert_eq!(rust_out, py_out);
    }

    /// Property: iterator pipeline matches `CPython` across mixed and all-negative integers and rejects overflow.
    /// Seam: [`run_iterator_pipeline`], [`format_iterator_input`], and [`parse_iterator_input`].
    /// Oracle: independent pure-`CPython` execution over the exact same integer streams.
    /// Fault: truncated `%` vs Euclidean modulo mismatch on negative checksums or silent overflow.
    /// Probe: replacing `.rem_euclid(modulus)` with `% modulus` on the checksum fails against `CPython` on the all-negative batch.
    #[test]
    fn iterator_pipeline_matches_pure_cpython_and_detects_overflow() {
        let values = generate_iterator_input(400, 31);
        let encoded = format_iterator_input(&values);
        assert_eq!(parse_iterator_input(&encoded).unwrap(), values);
        let rust_out = format_iterator_outcome(&run_iterator_pipeline(&values).unwrap());
        let py_out = run_python_oracle(
            WorkloadKind::IteratorPipeline.python_source(),
            encoded.as_bytes(),
        );
        assert_eq!(rust_out, py_out);

        let negatives = [-100_000_i64, -200_000, -300_000, -400_000];
        let neg_encoded = format_iterator_input(&negatives);
        let neg_rust = format_iterator_outcome(&run_iterator_pipeline(&negatives).unwrap());
        let neg_py = run_python_oracle(
            WorkloadKind::IteratorPipeline.python_source(),
            neg_encoded.as_bytes(),
        );
        assert_eq!(neg_rust, neg_py);
        assert!(run_iterator_pipeline(&[i64::MAX]).is_err());
    }

    #[test]
    fn iterator_pipeline_checks_the_product_before_subtraction() {
        let first_overflow = (1_i64 << 62) - 17;
        let valid = [first_overflow - 1, first_overflow + 1];
        let expected = "1|9223372036854775801|582343994";
        let source = ITERATOR_PIPELINE_PYTHON_SOURCE;
        let input = format_iterator_input(&valid);
        let result = run_iterator_pipeline(&valid).unwrap();
        assert_eq!(format_iterator_outcome(&result), expected);
        assert_eq!(run_python_oracle(source, input.as_bytes()), expected);

        for (values, reason) in [
            (&[first_overflow][..], "transform"),
            (&[i64::MAX][..], "transform"),
            (&[first_overflow - 1, 1][..], "sum"),
        ] {
            assert!(run_iterator_pipeline(values).is_err());
            let output = python_output(source, format_iterator_input(values).as_bytes());
            assert!(!output.status.success());
            assert_eq!(output.stdout, [] as [u8; 0]);
            let error = String::from_utf8_lossy(&output.stderr);
            let suffix = format!("OverflowError: i64 {reason} overflow");
            assert!(error.trim_end().ends_with(&suffix), "{error}");
        }

        let input = format_iterator_input(&[first_overflow]);
        let output = standalone_rust_output(ITERATOR_PIPELINE_RUST_SOURCE, input.as_bytes());
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("overflow"));
    }

    fn standalone_rust_output(source: &str, stdin_bytes: &[u8]) -> Output {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("crabinary-standalone-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src_path = dir.join("main.rs");
        let bin_path = dir.join("workload");
        std::fs::write(&src_path, source).unwrap();
        let compile = Command::new("rustc")
            .args(["--edition", "2024", "-C", "overflow-checks=on", "-o"])
            .arg(&bin_path)
            .arg(&src_path)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "rustc failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let output = workload_output(&mut Command::new(&bin_path), stdin_bytes);
        let _ = std::fs::remove_dir_all(&dir);
        output
    }

    fn run_standalone_rust_oracle(source: &str, stdin_bytes: &[u8]) -> String {
        let output = standalone_rust_output(source, stdin_bytes);
        oracle_payload("standalone rust workload", output)
    }

    /// Property: reopened price levels preserve their fixed level index and checksum across zero-quantity updates.
    /// Seam: [`run_order_book`], [`ORDER_BOOK_RUST_SOURCE`], and [`ORDER_BOOK_PYTHON_SOURCE`].
    /// Oracle: fixed 25-level bid price table (`bid[1] == 9995`, weight `2`) plus `CPython` and standalone Rust execution.
    /// Fault: erasing `prices[target]` on zero quantity shifts reopened prices into earlier vacant slots.
    /// Probe: resetting `prices[target] = 0` places `+10` at `bid_qty[0]` with checksum `10` instead of `bid_qty[1]` with checksum `20`.
    #[test]
    fn order_book_reopen_preserves_fixed_price_level_and_checksum() {
        let events = [
            OrderBookEvent {
                side: OrderSide::Bid,
                price: 9_995,
                qty_delta: -1,
            },
            OrderBookEvent {
                side: OrderSide::Bid,
                price: 9_995,
                qty_delta: 10,
            },
        ];
        let outcome = run_order_book(&events).unwrap();
        assert_eq!(outcome.bid_qty[0], 0);
        assert_eq!(outcome.bid_qty[1], 10);
        assert_eq!(outcome.checksum, 20);

        let encoded = format_order_book_events(&events);
        let rust_out = format_order_book_outcome(&outcome);
        let py_out = run_python_oracle(WorkloadKind::OrderBook.python_source(), encoded.as_bytes());
        let standalone_out =
            run_standalone_rust_oracle(WorkloadKind::OrderBook.rust_source(), encoded.as_bytes());
        assert_eq!(rust_out, py_out);
        assert_eq!(rust_out, standalone_out);
    }

    /// Property: valid `i64::MAX` quantities compute exact modular checksums without intermediate multiplication overflow.
    /// Seam: [`run_order_book`], [`ORDER_BOOK_RUST_SOURCE`], and [`ORDER_BOOK_PYTHON_SOURCE`].
    /// Oracle: `CPython` arbitrary-precision modular arithmetic (`i64::MAX * 26 % 1_000_000_007 == 570472029`).
    /// Fault: `i64` multiplication overflow panics in checked builds and diverges from `CPython` in unchecked builds.
    /// Probe: narrowing checksum accumulation back to `i64` panics on `ask_qty[0] * 26`.
    #[test]
    fn order_book_large_quantity_checksum_does_not_overflow() {
        let events = [OrderBookEvent {
            side: OrderSide::Ask,
            price: 10_005,
            qty_delta: i64::MAX,
        }];
        let outcome = run_order_book(&events).unwrap();
        assert_eq!(outcome.ask_qty[0], i64::MAX);
        assert_eq!(outcome.checksum, 570_472_029);

        let encoded = format_order_book_events(&events);
        let rust_out = format_order_book_outcome(&outcome);
        let py_out = run_python_oracle(WorkloadKind::OrderBook.python_source(), encoded.as_bytes());
        let standalone_out =
            run_standalone_rust_oracle(WorkloadKind::OrderBook.rust_source(), encoded.as_bytes());
        assert_eq!(rust_out, py_out);
        assert_eq!(rust_out, standalone_out);
    }

    /// Property: valid large `i64` iterator values compute exact modular checksums without intermediate overflow.
    /// Seam: [`run_iterator_pipeline`], [`ITERATOR_PIPELINE_RUST_SOURCE`], and [`ITERATOR_PIPELINE_PYTHON_SOURCE`].
    /// Oracle: `CPython` arbitrary-precision modular checksum over the same input stream.
    /// Fault: `i64` checksum weighting `value * (idx % 97 + 1)` overflows even when `value` and `sum` fit in `i64`.
    /// Probe: narrowing iterator checksum accumulation back to `i64` overflows on `value * 2`.
    #[test]
    fn iterator_pipeline_large_valid_value_checksum_does_not_overflow() {
        let values = [1_i64, 4_611_686_018_427_387_853_i64];
        let encoded = format_iterator_input(&values);
        let rust_out = format_iterator_outcome(&run_iterator_pipeline(&values).unwrap());
        let py_out = run_python_oracle(
            WorkloadKind::IteratorPipeline.python_source(),
            encoded.as_bytes(),
        );
        let standalone_out = run_standalone_rust_oracle(
            WorkloadKind::IteratorPipeline.rust_source(),
            encoded.as_bytes(),
        );
        assert_eq!(rust_out, py_out);
        assert_eq!(rust_out, standalone_out);
    }
}
