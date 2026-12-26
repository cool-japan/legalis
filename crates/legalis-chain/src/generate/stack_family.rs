//! Contracts for TON (FunC), Algorand (TEAL) and Stacks (Clarity).

use legalis_core::Statute;

use super::effects::{Coin, Outcome, Payment, coin_only, description, outcome};
use super::{Checks, contract, title};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::contract_identifier;
use crate::lowering::dialect::Language;
use crate::lowering::{InputKind, lower};
use crate::types_19::{GeneratedContract, TargetPlatform};

pub(super) fn func_statement(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| {
        format!(
            "    throw_unless({}, {test});  ;; {}\n",
            100 + checks.code(check),
            checks.refusal(check)
        )
    })
}

pub(super) fn teal_statement(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| {
        let code: String = test.lines().map(|line| format!("    {line}\n")).collect();
        format!("    // {}\n{code}    assert\n", checks.refusal(check))
    })
}

pub(super) fn clarity_statement(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, _| format!("    (asserts! {test} ERR-INVALID-PARAM)\n"))
}

const TONCOIN: Coin = Coin {
    symbol: "TON",
    decimals: 9,
    // The 120 bits of the type Coins.
    limit: (1 << 120) - 1,
};

const STACKS: Coin = Coin {
    symbol: "STX",
    decimals: 6,
    limit: u128::MAX,
};

/// What `apply_effect` does for the beneficiary, and the get-method that
/// reads it.
struct FuncEffect {
    constants: String,
    statements: &'static str,
    getter: String,
}

fn func_effect(outcome: &Outcome) -> ChainResult<FuncEffect> {
    let record = outcome.record();
    Ok(match outcome {
        Outcome::Granted | Outcome::Applied { .. } => FuncEffect {
            constants: String::new(),
            statements: "    record~dict_set_builder(267, beneficiary, begin_cell());\n    save_data();\n",
            getter: format!(
                r#"
;; Whether the owner has applied the effect to the beneficiary
int is_{record}(slice beneficiary) method_id {{
    load_data();
    (_, int found) = find(record, 267, beneficiary);
    return found;
}}
"#
            ),
        },
        Outcome::Paid(payment) => FuncEffect {
            constants: format!(
                r#"
;; What one application of the effect pays, in nanotons
const int PAYMENT = {};
;; For the fees of both messages; the rest goes back to the owner
const int FEES = 50000000;
;; Kept for the storage of the contract
const int RESERVE = 20000000;
"#,
                coin_only(payment, TONCOIN, "TON")?
            ),
            statements: r#"    throw_unless(105, msg_value >= PAYMENT + FEES);  ;; the owner sends the money
    int total = PAYMENT;
    (slice entry, int found) = find(record, 267, beneficiary);
    if (found) {
        total += entry~load_coins();
    }
    record~dict_set_builder(267, beneficiary, begin_cell().store_coins(total));
    save_data();
    raw_reserve(max(balance - msg_value, RESERVE), 0);
    ;; Does not bounce: the money also reaches an account without a contract
    send_raw_message(begin_cell()
        .store_uint(0x10, 6)
        .store_slice(beneficiary)
        .store_coins(PAYMENT)
        .store_uint(0, 107)
        .end_cell(), 1);
    send_raw_message(begin_cell()
        .store_uint(0x10, 6)
        .store_slice(sender)
        .store_coins(0)
        .store_uint(0, 107)
        .end_cell(), 128 + 2);
"#,
            getter: r#"
;; Total paid to a beneficiary, in nanotons
int paid(slice beneficiary) method_id {
    load_data();
    (slice entry, int found) = find(record, 267, beneficiary);
    return found ? entry~load_coins() : 0;
}
"#
            .to_string(),
        },
    })
}

/// What the effect adds to a Clarity contract.
struct ClarityEffect {
    definitions: String,
    parameter: &'static str,
    statements: String,
}

fn clarity_effect(outcome: &Outcome) -> ClarityEffect {
    let record = outcome.record().replace('_', "-");
    let paid = r#"
;; Total paid to each beneficiary, in the smallest units
(define-map paid principal uint)

(define-read-only (get-paid (applicant principal))
  (default-to u0 (map-get? paid applicant))
)
"#;
    let book = "    (map-set paid applicant (+ (get-paid applicant) amount))\n";
    match outcome {
        Outcome::Granted | Outcome::Applied { .. } => ClarityEffect {
            definitions: format!(
                r#"
;; To whom the owner has applied the effect
(define-map {record} principal bool)

(define-read-only (is-{record} (applicant principal))
  (default-to false (map-get? {record} applicant))
)
"#
            ),
            parameter: "",
            statements: format!("    (map-set {record} applicant true)\n"),
        },
        Outcome::Paid(Payment::Coin { amount }) => ClarityEffect {
            definitions: format!(
                "\n;; What one application of the effect pays, in micro-STX, from the account of the owner\n\
                 (define-constant PAYMENT u{amount})\n{paid}"
            ),
            parameter: "",
            statements: "    (map-set paid applicant (+ (get-paid applicant) PAYMENT))\n    \
                 (try! (stx-transfer? PAYMENT tx-sender applicant))\n"
                .to_string(),
        },
        Outcome::Paid(Payment::Token { units, divisor }) => ClarityEffect {
            definitions: format!(
                r#"
(define-constant ERR-WRONG-TOKEN (err u103))
(define-constant ERR-TOKEN-ALREADY-SET (err u104))
(define-constant ERR-TOKEN-DECIMALS (err u105))
(define-constant ERR-PAYMENT-FAILED (err u106))

;; The functions of a SIP-010 token that a payment uses
(define-trait payment-token
  (
    (transfer (uint principal principal (optional (buff 34))) (response bool uint))
    (get-balance (principal) (response uint uint))
    (get-decimals () (response uint uint))
  )
)

;; The token the owner chose for the currency of the statute
(define-data-var token-contract (optional principal) none)

;; Set the token, once. The owner answers for its value.
(define-public (set-payment-token (token <payment-token>))
  (begin
    (asserts! (is-eq contract-caller (var-get owner)) ERR-NOT-AUTHORIZED)
    (asserts! (is-none (var-get token-contract)) ERR-TOKEN-ALREADY-SET)
    (ok (var-set token-contract (some (contract-of token))))
  )
)
{paid}"#
            ),
            parameter: " (token <payment-token>)",
            statements: format!(
                r#"    (asserts! (is-eq (some (contract-of token)) (var-get token-contract)) ERR-WRONG-TOKEN)
    (let (
        (units (* u{units} (pow u10 (try! (contract-call? token get-decimals)))))
        (amount (/ units u{divisor}))
        (balance (try! (contract-call? token get-balance applicant)))
      )
      (asserts! (is-eq (* amount u{divisor}) units) ERR-TOKEN-DECIMALS)
  {book}      (asserts! (try! (contract-call? token transfer amount tx-sender applicant none)) ERR-PAYMENT-FAILED)
      (asserts! (is-eq (try! (contract-call? token get-balance applicant)) (+ balance amount)) ERR-PAYMENT-FAILED)
    )
"#
            ),
        },
    }
}

impl ContractGenerator {
    /// Generates a FunC contract whose get-method `check_eligibility` throws
    /// unless the statute applies to the stated facts (101 for the age, 102
    /// for the income, 103 for anything else, 104 for a negative number),
    /// and which applies the effect when its owner sends the message
    /// `1:uint32 beneficiary:MsgAddress`. A payment is made in Toncoin, which
    /// the owner attaches to the message; one in another currency is refused.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_ton(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::FunC, lower(statute, "TON")?.sorted());
        let FuncEffect {
            constants,
            statements,
            getter,
        } = func_effect(&outcome(statute, Some(TONCOIN))?)?;
        let parameters = checks
            .parameters()
            .iter()
            .map(|(name, kind)| format!("{kind} {name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let signs: String = checks
            .facts()
            .filter(|input| input.kind == InputKind::Number)
            .map(|input| format!("    throw_if(104, {} < 0);\n", input.name))
            .collect();
        let clock = if checks.rule.uses_time() {
            "    int current_time = now();\n"
        } else {
            ""
        };
        let source = format!(
            r#";; FunC contract for TON
;; {title}

#include "imports/stdlib.fc";

;; Initial data: the owner (MsgAddress) and an empty dictionary (a 0 bit)
global slice owner;
global cell record;  ;; one entry per beneficiary
{constants}
int same_address(slice a, slice b) asm "SDEQ";
(slice, int) find(cell dict, int key_len, slice key) asm(key dict key_len) "DICTGET" "NULLSWAPIFNOT";

() load_data() impure {{
    var ds = get_data().begin_parse();
    owner = ds~load_msg_addr();
    record = ds~load_dict();
}}

() save_data() impure {{
    set_data(begin_cell()
        .store_slice(owner)
        .store_dict(record)
        .end_cell());
}}

;; Whether the statute applies to the stated facts. Inputs (a yes/no fact is
;; 0 for no, a text is a slice of its UTF-8 bytes):
{notes}int check_eligibility({parameters}) method_id {{
{clock}{signs}{checks}    return -1;  ;; true in FunC
}}

;; Only the owner. {effect}
() apply_effect(slice sender, int balance, int msg_value, slice beneficiary) impure {{
    load_data();
    throw_unless(100, same_address(sender, owner));  ;; Only owner
    throw_unless(106, beneficiary.slice_bits() == 267);  ;; an account, addr_std without anycast
{statements}}}

() recv_internal(int my_balance, int msg_value, cell in_msg_full, slice in_msg_body) impure {{
    slice cs = in_msg_full.begin_parse();
    int flags = cs~load_uint(4);
    if (flags & 1) {{  ;; a bounced message
        return ();
    }}
    if (in_msg_body.slice_bits() < 32) {{  ;; a plain transfer, for the storage fees
        return ();
    }}
    int op = in_msg_body~load_uint(32);
    if (op == 0) {{  ;; a transfer with a comment
        return ();
    }}
    throw_unless(0xffff, op == 1);
    slice beneficiary = in_msg_body~load_msg_addr();
    in_msg_body.end_parse();
    apply_effect(cs~load_msg_addr(), my_balance, msg_value, beneficiary);
}}
{getter}"#,
            title = title(statute),
            notes = checks.input_notes(";;   "),
            checks = func_statement(&checks)?,
            effect = description(statute),
        );
        Ok(contract(
            contract_identifier(TargetPlatform::Ton, &statute.id),
            source,
            TargetPlatform::Ton,
            None,
        ))
    }

    /// Generates a TEAL approval program that approves a call only when the
    /// statute applies to the application arguments. It checks and does not
    /// apply the effect: group the call with the transaction that does.
    ///
    /// Updating and deleting the application is refused.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_teal(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(
            Language::Teal,
            lower(statute, "TEAL")?.with_age_and_income(),
        );
        let arguments: String = checks
            .rule
            .inputs
            .iter()
            .enumerate()
            .map(|(index, input)| match input.kind {
                InputKind::Time => {
                    format!("//   {index}: unused (the program reads LatestTimestamp)\n")
                }
                kind => format!(
                    "//   {index}: {} ({}): {}\n",
                    input.name,
                    Language::Teal.type_of(kind),
                    input.meaning
                ),
            })
            .collect();
        let source = format!(
            r#"#pragma version 8
// {title}

// Handle application calls
txn ApplicationID
int 0
==
bnz create_app

// Check eligibility
txn OnCompletion
int NoOp
==
bnz check_eligibility
err

// Application arguments:
{arguments}check_eligibility:
{checks}    int 1  // Return true
    return

create_app:
    // Initialize contract
    byte "owner"
    txn Sender
    app_global_put
    int 1
    return
"#,
            title = title(statute),
            checks = teal_statement(&checks)?,
        );
        Ok(contract(
            contract_identifier(TargetPlatform::Teal, &statute.id),
            source,
            TargetPlatform::Teal,
            None,
        ))
    }

    /// Generates a Clarity contract whose `check-eligibility` returns an
    /// error unless the statute applies to the stated facts, and whose
    /// `apply-effect` lets the owner (the deployer) record the effect or make
    /// the payment: in STX, or for any other currency in a SIP-010 token that
    /// the owner names, from the account of the owner.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_clarity(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(
            Language::Clarity,
            lower(statute, "Clarity")?.with_age_and_income(),
        );
        let name = contract_identifier(TargetPlatform::Clarity, &statute.id);
        let ClarityEffect {
            definitions,
            parameter,
            statements,
        } = clarity_effect(&outcome(statute, Some(STACKS))?);
        let parameters = checks
            .parameters()
            .iter()
            .map(|(name, kind)| format!("({name} {kind})"))
            .collect::<Vec<_>>()
            .join(" ");
        let (opening, error) = if checks.rule.uses_time() {
            (
                "  (let ((current_time (unwrap! (get-stacks-block-info? time (- stacks-block-height u1)) ERR-NO-CLOCK)))\n",
                "(define-constant ERR-NO-CLOCK (err u102))\n",
            )
        } else {
            ("  (begin\n", "")
        };
        let source = format!(
            r#";; {title}
;; Contract: {name}

;; Define contract owner
(define-data-var owner principal tx-sender)

;; Define error codes
(define-constant ERR-NOT-AUTHORIZED (err u100))
(define-constant ERR-INVALID-PARAM (err u101))
{error}
;; Check eligibility based on conditions. Inputs (a text is its UTF-8 bytes):
{notes}(define-read-only (check-eligibility {parameters})
{opening}{checks}    (ok true)
  )
)
{definitions}
;; Apply effect (only owner). {effect}
(define-public (apply-effect (applicant principal){parameter})
  (begin
    (asserts! (is-eq contract-caller (var-get owner)) ERR-NOT-AUTHORIZED)
{statements}    (ok true)
  )
)
"#,
            title = title(statute),
            notes = checks.input_notes(";;   "),
            checks = clarity_statement(&checks)?,
            effect = description(statute),
        );
        Ok(contract(name, source, TargetPlatform::Clarity, None))
    }
}
