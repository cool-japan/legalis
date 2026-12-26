//! Results of the generated contracts in an EVM, compared with calculations
//! made here from the definitions.
//!
//! `tests/fixtures/defi_evm.json` says how the results were made. Solidity
//! cannot be compiled in a test of this crate, so the digests of the sources
//! tie the results to the contracts that are generated now.

use num_bigint::BigUint;
use serde_json::Value;

use crate::evm::{hex_literal, keccak};
use crate::generate::tests::contracts::samples;
use crate::{ContractGenerator, GeneratedContract, TargetPlatform};

fn results() -> Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/defi_evm.json")).unwrap()
}

fn rows<'a>(results: &'a Value, name: &str) -> &'a [Value] {
    let rows = results[name].as_array().unwrap();
    assert!(!rows.is_empty());
    rows
}

fn float(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap_or_else(|| panic!("{value}"))
}

fn whole(value: &Value) -> u128 {
    value.as_str().unwrap().parse().unwrap()
}

fn close(what: &Value, got: f64, wanted: f64, tolerance: f64) {
    assert!(
        (got - wanted).abs() <= tolerance,
        "{what}: {got} instead of {wanted}"
    );
}

#[test]
fn the_results_belong_to_the_present_sources() {
    let results = results();
    let samples = samples();
    let digests = results["sources"].as_object().unwrap();
    assert_eq!(digests.len(), 10);
    for (name, digest) in digests {
        let file = format!("{name}.sol.txt");
        let (_, source) = samples.iter().find(|(f, _)| *f == file).unwrap();
        assert_eq!(
            digest.as_str().unwrap(),
            hex_literal(&keccak(source.as_bytes())),
            "{file} changed: run the contract again and renew the results"
        );
    }
}

/// `1.0001^exponent` as a fraction of `2^512`.
fn power_of_tick(exponent: u32) -> BigUint {
    let one = BigUint::from(1_u8) << 512_u32;
    let mut base = &one * 10_001_u32 / 10_000_u32;
    let mut result = one;
    let mut rest = exponent;
    while rest > 0 {
        if rest & 1 == 1 {
            result = (&result * &base) >> 512_u32;
        }
        base = (&base * &base) >> 512_u32;
        rest >>= 1;
    }
    result
}

#[test]
fn square_roots_of_tick_prices() {
    let results = results();
    let rows = rows(&results, "sqrt_price");
    for row in rows {
        let tick = row[0].as_i64().unwrap();
        let got: BigUint = row[1].as_str().unwrap().parse().unwrap();
        let mut power = power_of_tick(u32::try_from(tick.unsigned_abs()).unwrap());
        if tick < 0 {
            power = (BigUint::from(1_u8) << 1024_u32) / power;
        }
        // sqrt(power / 2^512) * 2^96
        let exact: BigUint = BigUint::sqrt(&(power << 512_u32)) >> 416_u32;
        let tolerance = 1_u8 + (&got >> 59);
        let difference = if got > exact {
            &got - &exact
        } else {
            &exact - &got
        };
        assert!(difference <= tolerance, "tick {tick}: {got}, not {exact}");
    }
    let ticks: Vec<i64> = rows.iter().map(|r| r[0].as_i64().unwrap()).collect();
    assert!(
        [0, 1, -1, 887_272, -887_272]
            .iter()
            .all(|t| ticks.contains(t))
    );
}

/// `(sold, received)` of a trade by the formulas of the whitepaper in real
/// numbers, range by range.
fn trade(row: &Value) -> (f64, f64, f64) {
    let q96 = 2_f64.powi(96);
    // 1.0001 is no double, and a power would multiply its error
    let root = |tick: i64| (tick as f64 / 2.0 * 0.0001_f64.ln_1p()).exp();
    let positions: Vec<(f64, f64, f64)> = rows(row, "positions")
        .iter()
        .map(|p| {
            (
                root(p[0].as_i64().unwrap()),
                root(p[1].as_i64().unwrap()),
                float(&p[2]),
            )
        })
        .collect();
    let down = row["zero_for_one"].as_bool().unwrap();
    let limit = float(&row["limit"]) / q96;
    let kept = 1.0 - row["fee"].as_f64().unwrap() / 1e6;
    let offered = float(&row["offered"]);
    let (mut price, mut left, mut received) = (float(&row["start"]) / q96, offered, 0.0);
    let mut edges: Vec<f64> = positions.iter().flat_map(|p| [p.0, p.1]).collect();
    edges.push(limit);
    edges.sort_by(f64::total_cmp);
    if down {
        edges.reverse();
    }
    let ahead = |a: f64, b: f64| if down { a < b } else { a > b };
    for edge in edges {
        if !ahead(edge, price) || ahead(edge, limit) || left <= 0.0 {
            continue;
        }
        let middle = (edge + price) / 2.0;
        let active: f64 = positions
            .iter()
            .filter(|p| p.0 < middle && middle < p.1)
            .map(|p| p.2)
            .sum();
        // Amounts of token0 and token1 between two prices
        let first = |a: f64, b: f64| active * (1.0 / a - 1.0 / b).abs();
        let second = |a: f64, b: f64| active * (b - a).abs();
        let needed = if down {
            first(edge, price)
        } else {
            second(edge, price)
        };
        let end = if left * kept >= needed {
            left -= needed / kept;
            edge
        } else {
            let paid = left * kept;
            left = 0.0;
            if down {
                1.0 / (1.0 / price + paid / active)
            } else {
                price + paid / active
            }
        };
        received += if down {
            second(end, price)
        } else {
            first(end, price)
        };
        price = end;
    }
    (offered - left, received, price * q96)
}

#[test]
fn trades_through_several_ranges() {
    let results = results();
    let mut ranges = 0;
    for row in rows(&results, "swaps") {
        let (sold, received, end) = trade(row);
        // A double has 16 digits: of the amounts, and of the liquidity whose
        // small changes of price are the amounts
        let scale = rows(row, "positions")
            .iter()
            .map(|p| float(&p[2]))
            .sum::<f64>();
        let tolerance = 60.0 + (scale + sold + received) * 1e-14;
        close(row, float(&row["amount_in"]), sold, tolerance);
        close(row, float(&row["amount_out"]), received, tolerance);
        close(row, float(&row["end"]) / end, 1.0, 1e-9);
        ranges += usize::from(row["positions"].as_array().unwrap().len() > 1);
    }
    assert!(ranges > 20);
}

/// The standard normal distribution by Simpson's rule on its density.
fn normal(x: f64) -> f64 {
    let end = x.clamp(-12.0, 12.0);
    let steps = 4000;
    let h = end / f64::from(steps);
    let density = |x: f64| (-x * x / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt();
    let sum: f64 = (0..=steps)
        .map(|i| {
            let weight = match i {
                0 => 1.0,
                i if i == steps => 1.0,
                i if i % 2 == 1 => 4.0,
                _ => 2.0,
            };
            weight * density(f64::from(i) * h)
        })
        .sum();
    0.5 + sum * h / 3.0
}

/// Black and Scholes (1973), equation 13, and put-call parity.
fn black_scholes(
    strike: f64,
    spot: f64,
    years: f64,
    volatility: f64,
    rate: f64,
    call: bool,
) -> f64 {
    let strike = strike * (-rate * years).exp();
    let deviation = volatility * years.sqrt();
    let price = if deviation == 0.0 {
        (spot - strike).max(0.0)
    } else {
        let d1 = (spot / strike).ln() / deviation + deviation / 2.0;
        spot * normal(d1) - strike * normal(d1 - deviation)
    };
    if call { price } else { price - spot + strike }
}

#[test]
fn option_prices() {
    let results = results();
    let rows = rows(&results, "option_prices");
    for row in rows {
        let [strike, spot, seconds, volatility, rate] = [0, 1, 2, 3, 4].map(|i| float(&row[i]));
        let wanted = black_scholes(
            strike,
            spot,
            seconds / 31_536_000.0,
            volatility / 1e18,
            rate / 1e18,
            row[5].as_bool().unwrap(),
        );
        close(row, float(&row[6]), wanted, 2.0 + strike.max(spot) * 1e-11);
    }
    // Hull, Options, Futures, and Other Derivatives: spot 42, strike 40,
    // 10% interest, 20% volatility, six months: 4.76 and 0.81.
    let cents = |row: &Value| (float(&row[6]) / 1e16).round();
    assert_eq!([cents(&rows[0]), cents(&rows[1])], [476.0, 81.0]);
}

#[test]
fn interest_of_loans() {
    let results = results();
    for row in rows(&results, "loans") {
        let lent = float(&row["lent"]);
        let used = lent / float(&row["supplied"]);
        // 5% a year at 80% utilization, 100% when everything is lent
        let rate = if used <= 0.8 {
            0.05 * used / 0.8
        } else {
            0.05 + 0.95 * (used - 0.8) / 0.2
        };
        close(row, float(&row["rate"]), rate * 1e18, 1e4);
        let years = row["seconds"].as_f64().unwrap() / 31_536_000.0;
        close(row, float(&row["debt"]), lent * (1.0 + rate * years), 1.01);
    }
}

#[test]
fn results_of_perpetual_positions() {
    let results = results();
    for row in rows(&results, "perpetuals") {
        let entry = row["entry_price"].as_u64().unwrap();
        let exit = row["exit_price"].as_u64().unwrap();
        // The size has 18 decimals, the token 6; sizes are whole tenths.
        let tenths = i128::try_from(whole(&row["size"]) / 10_u128.pow(17)).unwrap();
        let value = tenths * i128::from(entry) * 100_000;
        let change = tenths * (i128::from(exit) - i128::from(entry)) * 100_000;
        let profit = if row["is_long"].as_bool().unwrap() {
            change
        } else {
            -change
        };
        let margin = i128::try_from(whole(&row["collateral"])).unwrap() - value / 1000;
        let payout = (margin + profit.min(value)).max(0);
        assert_eq!(
            whole(&row["payout"]),
            u128::try_from(payout).unwrap(),
            "{row}"
        );
    }
}

/// The pool can lose the reserve of a position and win its collateral, no
/// more: a provider who leaves or joins before the position is settled gets
/// what it is worth.
#[test]
fn value_of_a_pool_with_a_position_beyond_its_limits() {
    let results = results();
    let mut limited = 0;
    for row in rows(&results, "pool_values") {
        let amount = |key: &str| i128::try_from(whole(&row[key])).unwrap();
        let price = |key: &str| i128::from(row[key].as_u64().unwrap()) * 1_000_000;
        let size = amount("size") / 10_i128.pow(18);
        let value = size * price("entry_price");
        let fee = value / 1000;
        let change = size * price("exit_price") - value;
        let won = if row["is_long"].as_bool().unwrap() {
            change
        } else {
            -change
        };
        let paid = won.clamp(fee - amount("collateral"), value);
        limited += usize::from(paid != won);
        assert_eq!(amount("value"), amount("funded") + fee - paid, "{row}");
    }
    assert!(limited >= 4);
}

#[test]
fn everybody_can_leave_while_a_validator_still_earns() {
    for row in rows(&results(), "exits") {
        assert_eq!(row["staked"], row["paid"], "{row}");
    }
}

#[test]
fn supplies_after_a_rebase() {
    let results = results();
    for row in rows(&results, "rebases") {
        let supply = i128::try_from(whole(&row["supply"])).unwrap();
        // In percent of the target
        let deviation = i128::try_from(whole(&row["price"]) / 10_u128.pow(16)).unwrap() - 100;
        let per_mille = if deviation.abs() <= 5 {
            0
        } else {
            deviation.clamp(-100, 100)
        };
        let wanted = supply + supply / 1000 * per_mille;
        assert_eq!(
            whole(&row["new_supply"]),
            u128::try_from(wanted).unwrap(),
            "{row}"
        );
    }
}

#[test]
fn shares_of_a_second_staker() {
    let results = results();
    for row in rows(&results, "stakes") {
        let first = whole(&row["first"]);
        let pooled = BigUint::from(first + whole(&row["reward"]));
        let exact = BigUint::from(whole(&row["second"])) * first / pooled;
        let got = BigUint::from(whole(&row["shares"]));
        let difference = if got > exact {
            got - exact
        } else {
            exact - got
        };
        assert!(difference <= BigUint::from(1000_u32), "{row}");
    }
}

/// Every run of up to 255 zero bytes becomes a zero and its length.
fn compress(data: &[u8]) -> Vec<u8> {
    data.chunk_by(|a, b| *a == 0 && *b == 0)
        .flat_map(|run| run.chunks(255))
        .flat_map(|run| match run[0] {
            0 => vec![0, u8::try_from(run.len()).unwrap()],
            byte => vec![byte],
        })
        .collect()
}

fn bytes(value: &Value) -> Vec<u8> {
    let text = value.as_str().unwrap().strip_prefix("0x").unwrap();
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn run_lengths_of_a_rollup() {
    let results = results();
    for row in rows(&results, "run_lengths") {
        assert_eq!(bytes(&row[1]), compress(&bytes(&row[0])), "{row}");
        assert_eq!(row[0], row[2]);
    }
}

/// The proofs are of a circuit in which the new root has the upper half of
/// the digest of the batch, and as its lower half the sum of the lower halves
/// of the digest and the old root.
#[test]
fn a_rollup_advances_with_a_valid_proof_only() {
    let halves = |bytes: &[u8]| {
        let half = |part: &[u8]| u128::from_be_bytes(part.try_into().unwrap());
        (half(&bytes[..16]), half(&bytes[16..32]))
    };
    let results = results();
    let (mut accepted, mut refused) = (0, 0);
    let mut root = results["batches"][0]["state_root"].clone();
    for row in rows(&results, "batches") {
        assert_eq!(row["state_root"], root, "{row}");
        let valid = row["what"].as_str().unwrap().starts_with("valid");
        assert_eq!(row["verified"], valid, "{row}");
        if valid {
            let digest = keccak(&bytes(&row["data"]));
            let (upper, lower) = halves(&digest);
            let (_, old) = halves(&bytes(&root));
            let next = (upper, lower.wrapping_add(old));
            assert_eq!(halves(&bytes(&row["new_root"])), next, "{row}");
            assert_eq!(row["revert"], Value::Null);
            root = row["new_root"].clone();
            accepted += 1;
        } else {
            assert_eq!(row["revert"], "Invalid proof", "{row}");
            refused += 1;
        }
        assert_eq!(row["root_after"], root, "{row}");
        assert_eq!(row["count"], accepted, "{row}");
    }
    assert_eq!((accepted, refused), (2, 10));
}

fn all(generator: &ContractGenerator, name: &str) -> Vec<crate::ChainResult<GeneratedContract>> {
    vec![
        generator.generate_concentrated_liquidity_amm(name),
        generator.generate_perpetual_futures(name),
        generator.generate_options_contract(name),
        generator.generate_lending_protocol(name),
        generator.generate_yield_aggregator(name),
        generator.generate_liquid_staking(name),
        generator.generate_algorithmic_stablecoin(name),
        generator.generate_rwa_tokenization(name),
    ]
}

#[test]
fn names_fill_the_templates() {
    let suffixes = [
        "ConcentratedAMM",
        "Perpetuals",
        "Options",
        "Lending",
        "YieldAggregator",
        "LiquidStaking",
        "Stablecoin",
        "RWA",
    ];
    let generator = ContractGenerator::new(TargetPlatform::Solidity);
    for (contract, suffix) in all(&generator, "Harbour").into_iter().zip(suffixes) {
        let contract = contract.unwrap();
        assert_eq!(contract.name, format!("Harbour{suffix}"));
        assert!(
            contract
                .source
                .contains(&format!("contract Harbour{suffix} is "))
        );
        assert!(!contract.source.contains("__"), "{suffix}");
        assert!(!contract.source.contains("Sample"), "{suffix}");
    }
}

#[test]
fn other_platforms_are_unsupported() {
    for contract in all(&ContractGenerator::new(TargetPlatform::Vyper), "Harbour") {
        assert!(contract.unwrap_err().is_unsupported());
    }
}
