//! What the configurations of these contracts mean. The contracts of
//! `generate::tests::distant` were compiled and their ABIs compared; their
//! behaviour was tested with Foundry.

use super::*;

fn g() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

/// The body of a function.
#[track_caller]
fn function<'a>(source: &'a str, name: &str) -> &'a str {
    let at = source
        .find(&format!("function {name}("))
        .unwrap_or_else(|| panic!("no function {name}"));
    let rest = &source[at..];
    &rest[..rest.find("\n    }\n").unwrap()]
}

/// The names of the functions in the ABI.
fn functions(contract: &GeneratedContract) -> Vec<String> {
    let abi: Vec<Value> = serde_json::from_str(contract.abi.as_deref().unwrap()).unwrap();
    abi.iter()
        .filter(|e| e["type"] == "function")
        .filter_map(|e| Some(e["name"].as_str()?.to_string()))
        .collect()
}

fn liquidation(parts: [bool; 3]) -> ChainResult<GeneratedContract> {
    g().generate_liquidation_cascade_prevention(&LiquidationCascadeConfig {
        circuit_breaker: parts[0],
        max_liquidation_per_block: 10,
        price_impact_threshold: 5,
        emergency_pause: parts[1],
        gradual_liquidation: parts[2],
    })
}

#[test]
fn a_liquidation_has_the_parts_that_were_asked_for() {
    let names = functions(&liquidation([true, true, false]).unwrap());
    assert!(names.contains(&"resume".to_string()));
    assert!(!names.contains(&"buy".to_string()));
    let gradual = liquidation([false, false, true]).unwrap();
    let names = functions(&gradual);
    assert!(names.contains(&"startGradualLiquidation".to_string()));
    assert!(names.contains(&"auctionPrice".to_string()));
    assert!(!names.contains(&"resume".to_string()));
    // Nothing triggers a pause without the breaker.
    assert!(liquidation([false, true, false]).is_err());
}

/// Paying back has to be possible in a pause and without a current price.
#[test]
fn a_borrower_can_always_leave_the_danger() {
    let source = liquidation([true; 3]).unwrap().source;
    for name in ["repay", "addCollateral"] {
        assert!(!function(&source, name).contains("whenNotPaused"), "{name}");
        assert!(!function(&source, name).contains("latestPrice"), "{name}");
    }
    assert!(function(&source, "_endIfHealthy").contains("try this.latestPrice()"));
    for name in ["borrow", "withdrawCollateral", "liquidate", "buy"] {
        assert!(function(&source, name).contains("whenNotPaused"), "{name}");
    }
}

/// The flags of 0.1.6 were public variables that nothing read.
#[test]
fn an_offering_has_its_exemptions() {
    let config = |d, s, restricted, days| SecComplianceConfig {
        regulation_d: d,
        regulation_s: s,
        regulation_a_plus: false,
        accredited_investor_check: false,
        transfer_restrictions: restricted,
        lockup_period_days: days,
    };
    let source = g()
        .generate_sec_compliance(&config(true, true, true, 180))
        .unwrap()
        .source;
    let issue = function(&source, "issue");
    for rule in [
        "require(regulationDEnabled",
        "require(accreditedInvestors[to]",
        "require(regulationSEnabled",
        "require(offshoreInvestors[to]",
        "require(regulationAPlusEnabled",
    ] {
        assert!(issue.contains(rule), "{rule}");
    }
    assert!(!source.contains("function mint("));
    for (d, s, restricted, days) in [(true, false, false, 180), (false, true, true, 0)] {
        let made = g().generate_sec_compliance(&config(d, s, restricted, days));
        assert!(made.is_err());
    }
    assert!(
        g().generate_sec_compliance(&config(false, false, false, 0))
            .is_ok()
    );
}

#[test]
fn data_is_used_for_its_purpose_and_with_consent() {
    let make = |on: bool| {
        g().generate_gdpr_compliance(&GdprComplianceConfig {
            right_to_erasure: on,
            right_to_portability: on,
            right_to_rectification: on,
            purpose_limitation: on,
            data_minimization: on,
            consent_management: on,
        })
        .unwrap()
    };
    let full = make(true).source;
    for name in ["storeData", "recordProcessing"] {
        assert!(
            function(&full, name).contains("_requireLawful("),
            "{name} asks for nothing"
        );
    }
    let lawful = function(&full, "_requireLawful");
    assert!(lawful.contains("purposes[purposeId]"));
    assert!(lawful.contains("consentGivenAt[user][purposeId] != 0"));
    // A right that was not asked for is no function that refuses.
    let plain = functions(&make(false));
    for name in ["eraseMyData", "rectifyData", "exportMyData", "giveConsent"] {
        assert!(!plain.contains(&name.to_string()), "{name}");
    }
}

fn launch(config: FairLaunchConfig) -> ChainResult<GeneratedContract> {
    g().generate_fair_launch(&config)
}

#[test]
fn a_launch_happens_once_and_its_team_waits() {
    let config = FairLaunchConfig {
        no_premine: true,
        sale_duration_blocks: 100,
        max_contribution_per_address: Some(5000),
        min_contribution: 1000,
        team_vesting_months: 12,
        anti_bot_protection: false,
    };
    let source = launch(config.clone()).unwrap().source;
    assert!(function(&source, "startSale").contains("require(saleStartBlock == 0"));
    // Seconds are compared with seconds; the end of the sale is a block.
    let vested = function(&source, "vestedTeamTokens");
    assert!(vested.contains("block.timestamp - closedAt"));
    assert!(!vested.contains("saleEndBlock"));
    // The team has an amount, which the constructor fixes.
    assert!(source.contains("uint256 public immutable teamAllocation;"));
    assert!(!source.contains("_mint(address(this)"));
    let premine = launch(FairLaunchConfig {
        no_premine: false,
        ..config.clone()
    });
    let premine = premine.unwrap().source;
    assert!(premine.contains("_mint(address(this), teamTokens);"));
    assert!(!premine.contains("No pre-mine"));

    for bad in [
        FairLaunchConfig {
            sale_duration_blocks: 0,
            ..config.clone()
        },
        FairLaunchConfig {
            max_contribution_per_address: Some(999),
            ..config
        },
    ] {
        assert!(launch(bad).is_err());
    }
}

fn roles(roles: &[&str], dynamic: bool, expiration: bool) -> ChainResult<GeneratedContract> {
    g().generate_enterprise_rbac(&RbacConfig {
        roles: roles.iter().map(ToString::to_string).collect(),
        hierarchical: false,
        dynamic_assignment: dynamic,
        role_expiration: expiration,
        audit_logging: false,
    })
}

/// With an expiry, a role of the plain `grantRole` was never valid, not even
/// that of the admin.
#[test]
fn a_role_without_an_end_stays() {
    let source = roles(&["Auditor"], true, true).unwrap().source;
    let valid = function(&source, "hasRole");
    assert!(valid.contains("expiresAt == 0 || expiresAt > block.timestamp"));
    assert!(function(&source, "hasValidRole").contains("return hasRole(role, account);"));
}

#[test]
fn roles_that_cannot_be_granted_later_have_holders() {
    let fixed = roles(&["Case Manager", "Auditor"], false, false).unwrap();
    assert!(
        fixed
            .source
            .contains("constructor(address[2] memory holders)")
    );
    assert!(
        fixed
            .source
            .contains("_grantRole(AUDITOR_ROLE, holders[1]);")
    );
    assert!(
        fixed
            .deployment_script
            .unwrap()
            .contains("[\"address[2] holders\"]")
    );
    assert!(roles(&["Auditor"], false, true).is_err());
    for names in [&["a", "A"][..], &["Default Admin"], &["x;y"]] {
        assert!(roles(names, true, false).is_err(), "{names:?}");
    }
}

/// Number 0 passed as a product before there was any, and whoever had the
/// role of a distributor could move every product.
#[test]
fn a_product_exists_and_its_holder_hands_it_over() {
    let source = g()
        .generate_supply_chain_verification(&SupplyChainConfig {
            track_origin: true,
            custody_chain: true,
            qa_checkpoints: true,
            condition_monitoring: true,
            counterfeit_protection: true,
            compliance_certification: true,
        })
        .unwrap()
        .source;
    assert!(function(&source, "createProduct").contains("productId = ++productCount;"));
    assert!(function(&source, "_requireLive").contains("products[productId].id != 0"));
    assert!(function(&source, "transferCustody").contains("msg.sender == holder[productId]"));
    assert!(function(&source, "acceptCustody").contains("msg.sender == pendingHolder[productId]"));
    assert!(
        function(&source, "reportCondition").contains("products[productId].certified = false;")
    );
}

fn trail(immutable: bool, payload: bool, encrypted: bool) -> GeneratedContract {
    g().generate_audit_trail(&AuditTrailConfig {
        immutable,
        comprehensive: true,
        include_sensitive_data: payload,
        retention_days: 365,
        encrypted,
        cryptographic_proof: true,
    })
    .unwrap()
}

/// The digest left out the severity, the description and the last entry.
#[test]
fn the_digest_of_an_entry_covers_all_of_it() {
    let source = trail(true, true, false).source;
    let digest = function(&source, "entryHash");
    let declared = &source[source.find("struct AuditEvent {").unwrap()..];
    let declared = &declared[..declared.find("    }\n").unwrap()];
    for field in declared.lines().skip(1) {
        let Some(name) = field.trim().strip_suffix(';') else {
            continue;
        };
        let name = name.rsplit(' ').next().unwrap();
        if name != "payload" {
            assert!(digest.contains(&format!("entry.{name}")), "{name}");
        }
    }
    let verify = function(&source, "verifyChain");
    assert!(verify.contains(": chainHash;"));
    assert!(verify.contains("i <= toEvent"));
}

#[test]
fn a_payload_is_removed_only_where_the_log_is_not_immutable() {
    let has =
        |contract: &GeneratedContract| functions(contract).contains(&"removePayload".to_string());
    assert!(!has(&trail(true, true, true)));
    assert!(!has(&trail(false, false, true)));
    let open = trail(false, true, true);
    assert!(has(&open));
    assert!(function(&open.source, "removePayload").contains("retentionDays * 1 days"));
    assert!(function(&open.source, "logEvent").contains("require(encrypted ||"));
}

/// The scripts called `deployed()`, which ethers 6 does not have, and gave
/// no arguments.
#[test]
fn a_script_asks_for_the_arguments_of_the_constructor() {
    let script = liquidation([true; 3]).unwrap().deployment_script.unwrap();
    assert!(script.contains(
        "[\"address collateral\", \"address debt\", \"address feed\", \"uint256 maxAge\", "
    ));
    assert!(script.contains("process.env.CONSTRUCTOR_ARGUMENTS"));
    assert!(script.contains("waitForDeployment()"));
    let plain = trail(true, false, false).deployment_script.unwrap();
    assert!(plain.contains("const values = [];"));
    assert!(!plain.contains("CONSTRUCTOR_ARGUMENTS"));
}
