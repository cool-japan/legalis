use super::{analyze, try_analyze};
use crate::types::SecurityAnalyzer;
use crate::types::{Severity, VulnerabilityType as Kind};
use crate::types_19::{GeneratedContract, TargetPlatform};

fn given(platform: TargetPlatform, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: "Case".to_string(),
        source: source.to_string(),
        platform,
        abi: None,
        deployment_script: None,
    }
}

/// Kind, severity and line of what is found.
fn found(platform: TargetPlatform, source: &str) -> Vec<(Kind, Severity, usize)> {
    try_analyze(&given(platform, source))
        .unwrap_or_else(|e| panic!("{e}: {source}"))
        .vulnerabilities
        .into_iter()
        .map(|v| (v.vulnerability_type, v.severity, v.line.unwrap()))
        .collect()
}

/// The kinds that are found in a contract with these members, which begin in
/// line 3.
fn solidity(members: &str) -> Vec<(Kind, usize)> {
    let source = format!("pragma solidity ^0.8.20;\ncontract Case {{\n{members}\n}}\n");
    let all = found(TargetPlatform::Solidity, &source);
    all.into_iter()
        .map(|(kind, _, line)| (kind, line))
        .collect()
}

const BASE: &str = "address public owner; mapping(address => uint256) balances; uint256 total; IERC20 immutable token; modifier onlyOwner() { require(msg.sender == owner); _; } function _pay(address to, uint256 amount) internal { token.safeTransfer(to, amount); }\n";

fn with_base(function: &str) -> Vec<(Kind, usize)> {
    solidity(&format!("{BASE}{function}"))
}

#[test]
fn money_leaves_only_on_somebodys_word() {
    let open = [
        "function f(address payable to, uint256 a) external { to.transfer(a); }",
        "function f(address to, uint256 a) external { (bool ok, ) = to.call{value: a}(\"\"); require(ok); }",
        "function f(address to, uint256 a) external { _pay(to, a); }",
        "function f(address to, uint256 a) external { address who = to; _pay(who, a); }",
        "function f() external { payable(msg.sender).transfer(address(this).balance); }",
        "function f(uint256 a) external { _pay(msg.sender, a); }",
        "function f(address target, bytes calldata data) external { (bool ok, ) = target.call(data); require(ok); }",
        "function f(address target, bytes calldata data) external { (bool ok, ) = target.delegatecall(data); require(ok); }",
        "function f(address from, uint256 a) external { token.transferFrom(from, msg.sender, a); }",
        "function f(address payable to) external { selfdestruct(to); }",
        "function f(address to, uint256 a) external { (bool ok, ) = address(token).call(abi.encodeWithSelector(IERC20.transfer.selector, to, a)); require(ok); }",
        "function f(address to, uint256 a) external { (bool ok, ) = address(token).call(abi.encodeWithSignature(\"transferFrom(address,address,uint256)\", owner, to, a)); require(ok); }",
        "function f(address to, uint256 a) external { (bool ok, ) = address(token).call(abi.encodeCall(IERC20.transfer, (to, a))); require(ok); }",
        // The state changes as the caller says.
        "function f(address to, uint256 a) external { balances[to] = a; }",
        "function f(uint256 a) external { total = a; }",
        "function f(address to) external payable { balances[to] = msg.value; }",
        // Questions that let everybody through.
        "function f(address to, uint256 a) external { require(msg.sender != address(0)); _pay(to, a); }",
        "function f(address to, uint256 a) external { require(msg.sender != owner); _pay(to, a); }",
        "function f(address to, uint256 a) external { if (msg.sender == owner) { total++; } _pay(to, a); }",
        "function f(address to, uint256 a) external { if (msg.sender != owner) { _pay(to, a); } }",
        "mapping(address => bool) blocked; function f(address to, uint256 a) external { require(!blocked[msg.sender]); _pay(to, a); }",
        "modifier free() { _; } function f(address to, uint256 a) external free { _pay(to, a); }",
    ];
    for function in open {
        assert!(
            with_base(function).contains(&(Kind::AccessControl, 4)),
            "{function}"
        );
    }
    let asked = [
        "function f(address to, uint256 a) external onlyOwner { _pay(to, a); }",
        "function f(address to, uint256 a) external { require(owner == msg.sender, \"no\"); _pay(to, a); }",
        "function f(address to, uint256 a) external { if (msg.sender != owner) revert(); _pay(to, a); }",
        "function f(address to, uint256 a) external { if (msg.sender != owner) return; _pay(to, a); }",
        "function f(address to, uint256 a) external { if (msg.sender == owner) { _pay(to, a); } }",
        "function f(address to, uint256 a) external { _pay(to, a); require(msg.sender == owner); }",
        "function _check() internal view { require(owner == _msgSender()); } function f(address to, uint256 a) external { _check(); _pay(to, a); }",
        "function isOwner() public view returns (bool) { return msg.sender == owner; } function f(address to, uint256 a) external { require(isOwner()); _pay(to, a); }",
        "mapping(address => bool) admins; function f(address to, uint256 a) external { require(admins[msg.sender]); _pay(to, a); }",
        "function f(address to, uint256 a) external { balances[msg.sender] -= a; _pay(to, a); }",
        "function f(uint256 a) external { require(balances[msg.sender] >= a); balances[msg.sender] -= a; _pay(msg.sender, a); }",
        "function f(address who) external { uint256 a = balances[who]; balances[who] = 0; _pay(who, a); }",
        "function f(uint256 a) external { _pay(owner, a); }",
        "function f(address to) external payable { balances[to] += msg.value; }",
        "function f(address to, uint256 a, bytes32 h, uint8 v, bytes32 r, bytes32 s) external { require(ecrecover(h, v, r, s) == owner); _pay(to, a); }",
        "function f(address to, uint256 a) external { token.safeTransferFrom(msg.sender, address(this), a); _pay(to, a); }",
        "function f() external payable { payable(msg.sender).transfer(msg.value); }",
        "function f(address to, uint256 a) external onlyRole(1) { _pay(to, a); }",
        "function f(address to, uint256 a) external { require(balances[to] == 0); balances[to] = a; }",
        "function f(uint256 a) external { require(block.timestamp > total); total = a; }",
    ];
    for function in asked {
        assert_eq!(with_base(function), [], "{function}");
    }
}

#[test]
fn new_tokens_need_a_right_to_make_them() {
    let open = "function mint(address to, uint256 a) external { _mint(to, a); }";
    assert_eq!(with_base(open), [(Kind::AccessControl, 4)]);
    for asked in [
        "function mint(address to, uint256 a) external onlyOwner { _mint(to, a); }",
        "function buy(uint256 a) external payable { require(msg.value == a); _mint(msg.sender, a); }",
        "function add(string calldata s) external { require(bytes(s).length > 0); _mint(msg.sender, total++); }",
    ] {
        assert_eq!(with_base(asked), [], "{asked}");
    }
}

#[test]
fn a_write_after_a_call_needs_a_lock() {
    let call = "(bool ok, ) = msg.sender.call{value: balances[msg.sender]}(\"\"); require(ok);";
    let late = format!("function f() external {{ {call} balances[msg.sender] = 0; }}");
    let kinds = with_base(&late);
    assert_eq!(kinds, [(Kind::Reentrancy, 4)]);
    // Others can read the old value meanwhile.
    let seen = format!(
        "function of(address a) external view returns (uint256) {{ return balances[a]; }} {late}"
    );
    assert_eq!(with_base(&seen), [(Kind::CrossContractReentrancy, 4)]);
    // Through a function of the contract.
    let deep = format!(
        "function _go() private {{ {call} }} function f() external {{ _go(); delete balances[msg.sender]; }}"
    );
    assert_eq!(with_base(&deep), [(Kind::Reentrancy, 4)]);
    let lock = "bool busy; modifier guard() { require(!busy); busy = true; _; busy = false; }";
    let fake = "bool busy; modifier guard() { _; }";
    let guarded = format!("function f() external guard {{ {call} balances[msg.sender] = 0; }}");
    assert_eq!(with_base(&format!("{lock} {guarded}")), []);
    assert_eq!(
        with_base(&format!("{fake} {guarded}")),
        [(Kind::Reentrancy, 4)]
    );
    for safe in [
        "function f() external { uint256 a = balances[msg.sender]; balances[msg.sender] = 0; (bool ok, ) = msg.sender.call{value: a}(\"\"); require(ok); }",
        "function f() external nonReentrant { (bool ok, ) = msg.sender.call{value: balances[msg.sender]}(\"\"); require(ok); balances[msg.sender] = 0; }",
        // One of two branches runs.
        "function f(bool x) external { if (x) { token.safeTransfer(msg.sender, balances[msg.sender]); } else { balances[msg.sender] = 0; } }",
        "function f() external { total = token.balanceOf(address(this)); }",
    ] {
        assert_eq!(with_base(safe), [], "{safe}");
    }
    // A plain transfer forwards too little gas today.
    let source = format!(
        "pragma solidity ^0.8.20;\ncontract Case {{\n{BASE}function f() external {{ payable(msg.sender).transfer(balances[msg.sender]); balances[msg.sender] = 0; }}\n}}\n"
    );
    assert_eq!(
        found(TargetPlatform::Solidity, &source),
        [(Kind::Reentrancy, Severity::Low, 4)]
    );
}

#[test]
fn a_role_changes_hands_by_its_holder() {
    for (function, line) in [
        ("function f(address a) external { owner = a; }", 4),
        ("function f() external { owner = msg.sender; }", 4),
        // What anybody has, or can get, is no approval.
        (
            "function f(address a) external { require(balances[a] != 0); owner = a; }",
            4,
        ),
        (
            "mapping(address => uint256) agreed;\nfunction g() external { agreed[msg.sender] = total; }\nfunction f(address a) external { require(agreed[a] != 0); owner = a; }",
            6,
        ),
        (
            "mapping(address => uint256) agreed;\nfunction g(address a) external onlyOwner { agreed[a] = 1; }\nfunction f(address a, address b) external { require(agreed[a] != 0); owner = b; }",
            6,
        ),
        (
            "function f(address a) external { require(a != owner); owner = a; }",
            4,
        ),
        (
            "mapping(address => bool) admins;\nfunction g() external view { require(admins[msg.sender]); }\nfunction f(address a) external { admins[a] = true; }",
            6,
        ),
        (
            "function f() external { require(tx.origin == owner); total = 1; }",
            4,
        ),
    ] {
        assert_eq!(
            with_base(function),
            [(Kind::PrivilegeEscalation, line)],
            "{function}"
        );
    }
    for function in [
        "function f(address a) external onlyOwner { owner = a; }",
        "address next; function f(address a) external onlyOwner { next = a; } function g() external { require(msg.sender == next); owner = next; delete next; }",
        "mapping(address => mapping(address => bool)) approved; function f(address a) external { approved[msg.sender][a] = true; }",
        "function f() external { require(msg.sender == tx.origin); total = 1; }",
        "mapping(address => uint256) agreed; function g(address a) external onlyOwner { agreed[a] = 1; } function f(address a) external { require(agreed[a] != 0); owner = a; }",
        "function f(address a) external initializer { owner = a; }",
    ] {
        let kinds = with_base(function);
        assert!(
            !kinds.iter().any(|(k, _)| *k == Kind::PrivilegeEscalation),
            "{function}"
        );
    }
    let first =
        "bool done; function f(address a) external { require(!done); done = true; owner = a; }";
    assert_eq!(with_base(first), [(Kind::FrontRunning, 4)]);
}

#[test]
fn a_dropped_result_is_found() {
    for function in [
        "function f() external { owner.call(\"\"); }",
        "function f() external { (, bytes memory data) = owner.call(\"x\"); data; }",
        "function f() external { token.transfer(owner, 1); }",
        "function f() external { payable(owner).send(1); }",
    ] {
        assert_eq!(
            with_base(function),
            [(Kind::UncheckedExternalCall, 4)],
            "{function}"
        );
    }
    for function in [
        "function f() external { (bool ok, ) = owner.call(\"\"); require(ok); }",
        "function f() external { require(token.transfer(owner, 1)); }",
        "function f() external { token.safeTransfer(owner, 1); }",
        "function f() external { IERC721(address(token)).transferFrom(address(this), owner, 1); }",
    ] {
        assert_eq!(with_base(function), [], "{function}");
    }
}

#[test]
fn old_compilers_wrap_around() {
    let body = "contract Case { uint256 n; function f() external { n += 1; } }";
    for (pragma, old) in [
        ("^0.7.6", true),
        (">=0.7.0 <0.9.0", true),
        ("0.6.12 || ^0.8.0", true),
        ("<0.9.0", true),
        ("*", true),
        ("0.7.0 - 0.8.4", true),
        ("^0.8.0", false),
        (">=0.8.4 <0.9.0", false),
        ("0.8.30", false),
        ("^0.8.0 || ^0.9.0", false),
        (">= 0.8.20", false),
    ] {
        let source = format!("pragma solidity {pragma};\n{body}");
        let kinds = found(TargetPlatform::Solidity, &source);
        assert_eq!(!kinds.is_empty(), old, "{pragma}: {kinds:?}");
        assert!(
            kinds
                .iter()
                .all(|k| *k == (Kind::IntegerOverflow, Severity::High, 1))
        );
    }
    let plain = "pragma solidity ^0.7.0;\ncontract Case { uint256 n; }";
    assert_eq!(found(TargetPlatform::Solidity, plain), []);
}

#[test]
fn prices_are_questioned() {
    let feed = "AggregatorV3Interface feed; IPool pool; IOracle oracle;\n";
    let of = |function: &str| solidity(&format!("{feed}{function}"));
    for function in [
        "function f() external view returns (uint256) { return oracle.price(); }",
        "function f() external view returns (int256 p) { (, p, , , ) = feed.latestRoundData(); }",
        "function f() external view returns (int256) { (, int256 p, , uint256 at, ) = feed.latestRoundData(); return p; }",
        "function f() external view returns (int256) { return feed.latestAnswer(); }",
        "function f() external view returns (uint256) { (uint112 a, uint112 b, ) = pool.getReserves(); return a / b; }",
    ] {
        assert_eq!(of(function), [(Kind::OracleManipulation, 4)], "{function}");
    }
    for function in [
        "function f() external view returns (uint256) { uint256 p = oracle.price(); require(p > 1 && p < 9); return p; }",
        "function f() external view returns (int256) { (, int256 p, , uint256 at, ) = feed.latestRoundData(); require(block.timestamp - at < 1 hours); return p; }",
    ] {
        assert_eq!(of(function), [], "{function}");
    }
}

#[test]
fn borrowed_tokens_decide_nothing() {
    for function in [
        "function f() external { require(token.balanceOf(msg.sender) > 100); total++; }",
        "function f() external { total += token.balanceOf(msg.sender); }",
    ] {
        assert_eq!(with_base(function), [(Kind::FlashLoan, 4)], "{function}");
    }
    for function in [
        "function f() external { total += votes.getPastVotes(msg.sender, block.number - 1); }",
        // What arrived is measured.
        "function f() external { uint256 b = token.balanceOf(msg.sender); total++; require(token.balanceOf(msg.sender) - b == 5); }",
    ] {
        assert_eq!(with_base(function), [], "{function}");
    }
}

#[test]
fn a_secret_belongs_to_its_finder() {
    let open = "bytes32 h; function f(bytes32 s) external { require(keccak256(abi.encode(s)) == h); payable(msg.sender).transfer(1); }";
    assert_eq!(with_base(open), [(Kind::FrontRunning, 4)]);
    let bound = "mapping(address => bytes32) h; function f(bytes32 s) external { require(keccak256(abi.encode(msg.sender, s)) == h[msg.sender]); payable(msg.sender).transfer(1); }";
    assert_eq!(with_base(bound), []);
}

#[test]
fn a_swap_has_a_limit_and_an_end() {
    for (function, line) in [
        (
            "function swap(uint256 amount) external { total++; amount; }",
            4,
        ),
        (
            "function f(uint256 a, address[] calldata p, uint256 until) external onlyOwner { router.swapExactTokensForTokens(a, 0, p, owner, until); }",
            4,
        ),
        (
            "function f(uint256 a, uint256 m, address[] calldata p) external onlyOwner { router.swapExactTokensForTokens(a, m, p, owner, block.timestamp); }",
            4,
        ),
        (
            "function f(uint256 a) external onlyOwner { router.exactInputSingle(ISwapRouter.ExactInputSingleParams({amountIn: a, amountOutMinimum: 0, sqrtPriceLimitX96: 0})); }",
            4,
        ),
        (
            "function swap(uint256 a, uint256 minOut) external { require(a > minOut); total++; }",
            4,
        ),
    ] {
        assert_eq!(with_base(function), [(Kind::Mev, line)], "{function}");
    }
    for function in [
        "function swap(uint256 a, uint256 minOut, uint256 deadline) external { require(a > minOut && block.timestamp <= deadline); total++; }",
        "function f(uint256 a, uint256 m, address[] calldata p, uint256 until) external onlyOwner { router.swapExactTokensForTokens(a, m, p, owner, until); }",
        "function f(uint256 a, uint256 m) external onlyOwner { router.exactInputSingle(ISwapRouter.ExactInputSingleParams({amountIn: a, amountOutMinimum: m, sqrtPriceLimitX96: 0})); }",
    ] {
        assert_eq!(with_base(function), [], "{function}");
    }
}

#[test]
fn one_refusal_does_not_stop_the_others() {
    let list = "address payable[] holders; function join() external { holders.push(payable(msg.sender)); }";
    let push = format!(
        "{list} function f() external onlyOwner {{ for (uint256 i = 0; i < holders.length; i++) {{ holders[i].transfer(1); }} }}"
    );
    assert_eq!(with_base(&push), [(Kind::DenialOfService, 4)]);
    let given = "function f(address payable[] calldata to) external onlyOwner { for (uint256 i = 0; i < to.length; i++) { to[i].transfer(1); } }";
    assert_eq!(with_base(given), []);
}

#[test]
fn a_verifier_looks_at_what_it_is_given() {
    for function in [
        "function verifyAge(bytes calldata proof) external pure returns (bool) { return true; }",
        "function verifyAge(bytes calldata) external pure returns (bool) { return true; }",
        "function isValidProof(bytes calldata proof) external pure returns (bool) { require(proof.length > 0); return true; }",
        "function verify(bytes32 root) external pure returns (bool ok) { if (root == bytes32(0)) revert(); ok = true; }",
    ] {
        assert_eq!(solidity(function), [(Kind::AccessControl, 3)], "{function}");
    }
    for function in [
        "function verifyAge(uint256 age) external pure returns (bool) { return age >= 18; }",
        "function verify(bytes32 a, bytes32 b) external pure returns (bool) { require(sha256(abi.encode(a)) == b); return true; }",
        "function checkEligibility(uint256 age) external pure returns (bool) { return true; }",
    ] {
        assert_eq!(solidity(function), [], "{function}");
    }
}

#[test]
fn bases_and_libraries_of_the_source_are_followed() {
    let source = "pragma solidity ^0.8.20;\nabstract contract Owned { address owner; modifier onlyOwner() virtual { require(msg.sender == owner); _; } function take(address payable to) public virtual onlyOwner { to.transfer(1); } }\nlibrary Sender { function pass(address payable to, uint256 a) internal { to.transfer(a); } }\ncontract Safe is Owned { }\ncontract Loose is Owned {\n using Sender for address payable;\n function take(address payable to) public override { to.pass(2); }\n}\n";
    let kinds = found(TargetPlatform::Solidity, source);
    assert_eq!(kinds, [(Kind::AccessControl, Severity::Critical, 7)]);
}

#[test]
fn what_cannot_be_read_is_said() {
    for (platform, source) in [
        (TargetPlatform::Solidity, "contract Case { function"),
        (TargetPlatform::Solidity, ""),
        (TargetPlatform::Vyper, "x: uint256"),
        (TargetPlatform::Move, "module a::b { /* open"),
        (TargetPlatform::Teal, "// nothing"),
        (TargetPlatform::Teal, "b nowhere"),
        (TargetPlatform::Circom, "pragma circom 2.0.0;"),
        (TargetPlatform::Noir, "global X: u8 = 1;"),
        (TargetPlatform::CosmWasm, "contract Case { }"),
    ] {
        let contract = given(platform, source);
        assert!(
            SecurityAnalyzer::try_analyze(&contract).is_err(),
            "{platform:?}"
        );
        let closed = analyze(&contract);
        assert_eq!(closed.score, 0);
        assert!(
            closed.vulnerabilities[0]
                .description
                .starts_with("Not analysed")
        );
    }
    // Calls that double at every level.
    let mut source = String::from("contract Case { uint256 n; function f0() public { n++; }");
    for i in 1..23 {
        source += &format!(" function f{i}() public {{ f{0}(); f{0}(); }}", i - 1);
    }
    source.push('}');
    assert!(try_analyze(&given(TargetPlatform::Solidity, &source)).is_err());
}

/// The reviewed sources of the generators for a directory of `tests/golden`.
fn golden(directory: &str) -> Vec<(String, String)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(directory);
    let mut out: Vec<(String, String)> = std::fs::read_dir(path)
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_to_string(&path).unwrap())
        })
        .collect();
    out.sort();
    out
}

const PLATFORMS: [TargetPlatform; 24] = [
    TargetPlatform::Solidity,
    TargetPlatform::RustWasm,
    TargetPlatform::Ink,
    TargetPlatform::Vyper,
    TargetPlatform::Move,
    TargetPlatform::Cairo,
    TargetPlatform::CosmWasm,
    TargetPlatform::Ton,
    TargetPlatform::Teal,
    TargetPlatform::Sway,
    TargetPlatform::Clarity,
    TargetPlatform::Noir,
    TargetPlatform::Leo,
    TargetPlatform::Circom,
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::ArbitrumStylus,
    TargetPlatform::Solana,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
    TargetPlatform::PolkadotAssetHub,
    TargetPlatform::AvalancheSubnet,
    TargetPlatform::Near,
];

fn platform_of(name: &str) -> Option<TargetPlatform> {
    let first = name.split('.').next()?;
    let first = first.strip_suffix("Batch").unwrap_or(first);
    if name.contains("_circuit.") {
        return Some(TargetPlatform::Circom);
    }
    let named = PLATFORMS.into_iter().find(|p| format!("{p:?}") == first);
    named.or(if name.ends_with(".sol.txt") {
        Some(TargetPlatform::Solidity)
    } else if name.ends_with(".vy.txt") {
        Some(TargetPlatform::Vyper)
    } else if name.ends_with(".circom.txt") {
        Some(TargetPlatform::Circom)
    } else {
        None
    })
}

#[test]
fn the_generated_statutes_have_no_findings() {
    let mut count = 0;
    for (name, source) in golden("").into_iter().chain(golden("effects")) {
        let platform = platform_of(&name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(found(platform, &source), [], "{name}");
        count += 1;
    }
    assert!(count > 80, "{count}");
}

#[test]
fn a_statute_without_its_owner_check_is_found() {
    let checks = [
        "require(msg.sender == owner",
        "assert msg.sender == self.owner",
        "assert(get_caller_address() == self.owner.read()",
        "(asserts! (is-eq contract-caller (var-get owner))",
        "assert_eq(caller, std::ctx::program_owner())",
        "assert!(signer::address_of(account) == contract.owner",
        "require!(env::predecessor_account_id() == self.owner",
        "throw_unless(100, same_address(sender, owner))",
    ];
    let mut seen = std::collections::BTreeSet::new();
    for (name, source) in golden("effects") {
        let platform = platform_of(&name).unwrap();
        let mut open: String = source
            .lines()
            .filter(|line| !checks.iter().any(|check| line.contains(check)))
            .map(|line| format!("{line}\n"))
            .collect();
        for block in [
            "        if self.vm().msg_sender() != self.owner.get() {\n            return Err(b\"Only owner\".to_vec());\n        }\n",
            "    if info.sender != state.owner {\n        return Err(StdError::msg(\"Unauthorized\"));\n    }\n",
            "            msg_sender().unwrap() == Identity::Address(OWNER),\n",
        ] {
            open = open.replace(block, "");
        }
        open = open.replace(" onlyOwner", "");
        assert_ne!(open, source, "{name}: no check was found to remove");
        let kinds = found(platform, &open);
        // Here the caller pays with the own money, for whoever it likes.
        let own_money = name.contains("coin-payment") || name == "Clarity.token-payment.txt";
        if kinds.is_empty() {
            assert!(own_money, "{name}");
        } else {
            seen.insert(format!("{platform:?}"));
        }
    }
    assert_eq!(seen.len(), 13, "{seen:?}");
}

#[test]
fn the_other_generated_contracts_have_no_grave_findings() {
    let mut count = 0;
    for (name, source) in golden("contracts") {
        let Some(platform) = platform_of(&name) else {
            continue;
        };
        let grave: Vec<_> = found(platform, &source)
            .into_iter()
            .filter(|(_, severity, _)| matches!(severity, Severity::Critical | Severity::High))
            .collect();
        assert_eq!(grave, [], "{name}");
        count += 1;
    }
    assert!(count > 150, "{count}");
}

/// The kinds with their lines.
fn kinds(platform: TargetPlatform, source: &str) -> Vec<(Kind, usize)> {
    let all = found(platform, source);
    all.into_iter()
        .map(|(kind, _, line)| (kind, line))
        .collect()
}

#[test]
fn vyper_is_read_by_its_indentation() {
    let head = "# owner\nowner: address\nbalances: HashMap[address, uint256]\n";
    let of = |text: &str| kinds(TargetPlatform::Vyper, &format!("{head}{text}"));
    let guard = "    assert msg.sender == self.owner\n";
    let pay = |guard: &str| {
        format!(
            "@external\ndef pay(to: address, a: uint256):\n    \"\"\"Pays: msg.sender == self.owner\"\"\"\n{guard}    send(to, a)\n"
        )
    };
    assert_eq!(of(&pay("")), [(Kind::AccessControl, 5)]);
    assert_eq!(of(&pay(guard)), []);
    let helper = "@internal\ndef _only_owner():\n    assert self.owner == msg.sender\n";
    assert_eq!(of(&(pay("    self._only_owner()\n") + helper)), []);
    let role = "@external\ndef give(to: address):\n    self.owner = to\n";
    assert_eq!(of(role), [(Kind::PrivilegeEscalation, 5)]);
    let drain = "@external\ndef drain():\n    send(msg.sender, self.balance)\n";
    assert_eq!(of(drain), [(Kind::AccessControl, 5)]);
    let late = |mark: &str| {
        format!(
            "@external\n{mark}def out():\n    raw_call(\n        msg.sender, b\"\",\n        value=self.balances[msg.sender])\n    self.balances[msg.sender] = 0\n"
        )
    };
    assert_eq!(of(&late("")), [(Kind::Reentrancy, 9)]);
    assert_eq!(of(&late("@nonreentrant(\"lock\")\n")), []);
    let dropped = "@external\ndef f():\n    assert msg.sender == self.owner\n    raw_call(self.owner, b\"\", revert_on_failure=False)\n";
    assert_eq!(of(dropped), [(Kind::UncheckedExternalCall, 7)]);
    let swap = "@external\ndef swap(a: uint256):\n    self.balances[msg.sender] -= a\n";
    assert_eq!(of(swap), [(Kind::Mev, 5)]);
    let limited =
        "@external\ndef swap(a: uint256, min_out: uint256):\n    self.balances[msg.sender] -= a\n";
    assert_eq!(of(limited), []);
    let view = "@external\n@view\ndef f(a: address) -> uint256:\n    return self.balances[a]\n";
    assert_eq!(of(view), []);
}

#[test]
fn each_language_has_its_word_for_the_caller() {
    // An open function that changes an owner, and one that asks first.
    let cases = [
        (
            TargetPlatform::Move,
            "module a::b {\n public entry fun set(s: &signer, new: address) acquires B {\n  let b = borrow_global_mut<B>(@a);\n  ASK\n  b.owner = new;\n }\n}\n",
            "assert!(signer::address_of(s) == b.owner, 1);",
            Kind::AccessControl,
        ),
        (
            TargetPlatform::Cairo,
            "#[starknet::contract]\nmod b { #[external(v0)] fn set(ref self: ContractState, new: ContractAddress) {\n ASK\n self.owner.write(new); } }\n",
            "assert(get_caller_address() == self.owner.read(), 'Only owner');",
            Kind::PrivilegeEscalation,
        ),
        (
            TargetPlatform::Sway,
            "contract;\nimpl C for Contract { fn set(new: Identity) {\n ASK\n storage.owner.write(new); } }\n",
            "require(msg_sender().unwrap() == storage.owner.read(), 1);",
            Kind::PrivilegeEscalation,
        ),
        (
            TargetPlatform::Near,
            "#[near]\nimpl C { pub fn set(&mut self, new: AccountId) {\n ASK\n self.owner = new; } }\n",
            "require!(env::predecessor_account_id() == self.owner);",
            Kind::PrivilegeEscalation,
        ),
        (
            TargetPlatform::Ink,
            "#[ink::contract]\nmod c { impl C { #[ink(message)]\n pub fn set(&mut self, new: AccountId) {\n ASK\n self.owner = new; } } }\n",
            "if self.env().caller() != self.owner { return; }",
            Kind::PrivilegeEscalation,
        ),
        (
            TargetPlatform::ArbitrumStylus,
            "#[public]\nimpl C { pub fn set(&mut self, new: Address) {\n ASK\n self.owner.set(new); } }\n",
            "if self.vm().msg_sender() != self.owner.get() { return; }",
            Kind::PrivilegeEscalation,
        ),
        (
            TargetPlatform::Clarity,
            "(define-data-var owner principal tx-sender)\n(define-public (set-owner (new principal)) (begin\n ASK\n (print tx-sender)\n (ok (var-set owner new))))\n",
            "(asserts! (is-eq tx-sender (var-get owner)) (err u1))",
            Kind::PrivilegeEscalation,
        ),
        (
            TargetPlatform::Ton,
            "() set(slice sender, slice new) impure {\n ASK\n owner = new;\n set_data(begin_cell().store_slice(owner).end_cell());\n}\n() recv_internal(int v, cell m, slice b) impure {\n set(m.begin_parse(), b);\n}\n",
            "throw_unless(1, equal_slices(sender, owner));",
            Kind::AccessControl,
        ),
        (
            TargetPlatform::Leo,
            "program a.aleo {\n mapping owners: u8 => address;\n async transition set(new: address) -> Future { return finalize_set(self.caller, new); }\n}\nasync function finalize_set(caller: address, new: address) {\n ASK\n Mapping::set(owners, 0u8, new);\n}\n",
            "assert_eq(caller, Mapping::get(owners, 0u8));",
            Kind::AccessControl,
        ),
        (
            TargetPlatform::Solana,
            "#[program]\npub mod p { pub fn set(ctx: Context<Set>, new: Pubkey) -> Result<()> {\n ASK\n ctx.accounts.state.owner = new; Ok(()) } }\n#[derive(Accounts)]\npub struct Set<'info> { #[account(mut)] pub state: Account<'info, State>, pub by: Signer<'info> }\n",
            "require_keys_eq!(ctx.accounts.by.key(), ctx.accounts.state.owner);",
            Kind::PrivilegeEscalation,
        ),
    ];
    for (platform, source, ask, kind) in cases {
        let open = kinds(platform, &source.replace("ASK", ""));
        assert!(
            open.iter().any(|(k, _)| *k == kind),
            "{platform:?}: {open:?}"
        );
        let asked = kinds(platform, &source.replace("ASK", ask));
        assert!(
            asked.iter().all(|(k, _)| *k == Kind::DenialOfService),
            "{platform:?}: {asked:?}"
        );
    }
}

#[test]
fn each_message_of_cosmwasm_is_a_function() {
    let source = "#[entry_point]\npub fn execute(deps: DepsMut, env: Env, info: MessageInfo, msg: ExecuteMsg) -> StdResult<Response> {\n    match msg {\n        ExecuteMsg::Set { owner } => set(deps, info, owner),\n        ExecuteMsg::Reset {} => reset(deps),\n    }\n}\nfn set(deps: DepsMut, info: MessageInfo, owner: Addr) -> StdResult<Response> {\n    if info.sender != OWNER.load(deps.storage)? { return Err(no()); }\n    OWNER.save(deps.storage, &owner)?;\n    Ok(Response::new())\n}\nfn reset(deps: DepsMut) -> StdResult<Response> {\n    COUNT.save(deps.storage, &0)?;\n    Ok(Response::new())\n}\n";
    assert_eq!(
        kinds(TargetPlatform::CosmWasm, source),
        [(Kind::AccessControl, 5)]
    );
}

#[test]
fn a_panic_in_a_contract_is_found() {
    let source = "#[near]\nimpl C {\n    pub fn get(&self) -> u8 {\n        // .unwrap()\n        self.list.get(0).unwrap()\n    }\n}\n#[cfg(test)]\nmod tests { fn t() { x().unwrap(); } }\n";
    assert_eq!(
        kinds(TargetPlatform::Near, source),
        [(Kind::DenialOfService, 5)]
    );
}

#[test]
fn verifiers_of_every_language_are_read() {
    for (platform, yes, no) in [
        (
            TargetPlatform::Cairo,
            "fn verify_proof(proof: Span<felt252>) -> bool { true }",
            "fn verify_proof(proof: Span<felt252>) -> bool { check(proof) }",
        ),
        (
            TargetPlatform::Sway,
            "fn is_valid(sig: B512) -> bool { return true; }",
            "fn is_valid(sig: B512) -> bool { ec_recover(sig, m).is_ok() }",
        ),
        (
            TargetPlatform::Ton,
            "int verify_proof(slice proof) { return -1; }",
            "int verify_proof(slice proof) { return check(proof); }",
        ),
        (
            TargetPlatform::Near,
            "fn verify(proof: Vec<u8>) -> Result<bool, E> { if proof.is_empty() { return Err(E); } Ok(true) }",
            "fn verify(proof: Vec<u8>) -> Result<bool, E> { if proof[0] == 1 { return Err(E); } Ok(true) }",
        ),
        (
            TargetPlatform::Noir,
            "fn verify_age(age: u8) -> bool { true } fn main(a: u8) { assert(verify_age(a)); }",
            "fn verify_age(age: u8) -> bool { age > 17 } fn main(a: u8) { assert(verify_age(a)); }",
        ),
    ] {
        assert_eq!(kinds(platform, yes), [(Kind::AccessControl, 1)], "{yes}");
        assert_eq!(kinds(platform, no), [], "{no}");
    }
}

#[test]
fn every_path_of_teal_asks() {
    let create = "#pragma version 8\ntxn ApplicationID\nbz create\n";
    let end = "create:\nbyte \"owner\"\ntxn Sender\napp_global_put\nint 1\nreturn\n";
    let of = |body: &str| kinds(TargetPlatform::Teal, &format!("{create}{body}{end}"));
    // Who comes here can also replace the program.
    assert_eq!(
        of("byte \"n\"\nint 1\napp_global_put\nint 1\nreturn\n"),
        [(Kind::AccessControl, 7), (Kind::AccessControl, 6)]
    );
    let kind = "txn OnCompletion\nint NoOp\n==\nassert\n";
    assert_eq!(of(&format!("{kind}int 1\nreturn\n")), []);
    assert_eq!(
        of(&format!(
            "{kind}itxn_begin\nitxn_submit // txn Sender\nint 1\nreturn\n"
        )),
        [(Kind::AccessControl, 9)]
    );
    let ask = "txn Sender\nbyte \"owner\"\napp_global_get\n==\nassert\n";
    assert_eq!(
        of(&format!("{ask}itxn_begin\nitxn_submit\nint 1\nreturn\n")),
        []
    );
    let sub = "callsub ask\nitxn_begin\nitxn_submit\nint 1\nreturn\nask:\ntxn Sender\nglobal CreatorAddress\n==\nassert\nretsub\n";
    assert_eq!(of(sub), []);
}

#[test]
fn circuits_tie_down_their_signals() {
    let circom = |body: &str| {
        kinds(
            TargetPlatform::Circom,
            &format!(
                "pragma circom 2.0.0;\ntemplate T() {{\n signal input a;\n signal output b;\n{body}\n}}\ncomponent main = T();\n"
            ),
        )
    };
    let kind = Kind::AccessControl;
    assert_eq!(circom(" b <== a * a;"), []);
    assert_eq!(
        circom(" b <-- a * a;"),
        [(kind.clone(), 5), (kind.clone(), 3)]
    );
    assert_eq!(circom(" b <-- 1 / a;\n b * a === 1;"), []);
    assert_eq!(circom(" b <== 1;"), [(kind.clone(), 3)]);
    assert_eq!(
        circom(" var s = 0;\n for (var i = 0; i < 2; i++) { s += a; }\n b <== s;"),
        []
    );
    assert_eq!(
        circom(" component c = N();\n c.in <-- a;\n b <== c.out;"),
        [(kind.clone(), 6), (kind.clone(), 3)]
    );
    let noir = |source: &str| kinds(TargetPlatform::Noir, source);
    assert_eq!(noir("fn main(a: u8, b: pub u8) { assert(a == b); }"), []);
    assert_eq!(
        noir("fn main(a: u8, b: pub u8) { assert(a == 1); }"),
        [(kind.clone(), 1)]
    );
    assert_eq!(noir("fn main(a: u8) { let b = a; }"), [(kind.clone(), 1)]);
    assert_eq!(noir("fn main(a: u8) -> pub u8 { a }"), []);
    assert_eq!(
        noir(
            "unconstrained fn g(a: u8) -> u8 { a }\nfn main(a: u8) {\n let r = unsafe { g(a) };\n assert(a > 1);\n}"
        ),
        [(kind, 3)]
    );
    assert_eq!(
        noir(
            "unconstrained fn g(a: u8) -> u8 { a }\nfn main(a: u8) {\n let r = unsafe { g(a) };\n assert(a == r);\n}"
        ),
        []
    );
}

#[test]
fn the_score_counts_the_findings() {
    let source = "pragma solidity ^0.8.20;\ncontract Case {\n address owner;\n function f() external { owner.call(\"\"); }\n function give(address a) external { owner = a; }\n}\n";
    let analysis = analyze(&given(TargetPlatform::Solidity, source));
    assert_eq!(analysis.vulnerabilities.len(), 2);
    // The worst comes first: critical 30, medium 10.
    assert_eq!(analysis.vulnerabilities[0].severity, Severity::Critical);
    assert_eq!(analysis.score, 60);
}

mod any_input {
    use super::*;
    use proptest::prelude::*;

    fn sources() -> Vec<(TargetPlatform, String)> {
        ["", "effects", "contracts"]
            .into_iter()
            .flat_map(golden)
            .filter_map(|(name, source)| Some((platform_of(&name)?, source)))
            .collect()
    }

    fn cut(source: &str, at: usize) -> usize {
        let mut at = at % (source.len() + 1);
        while !source.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    proptest! {
        #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::with_cases(400) })]

        /// Parts of a source taken away, doubled or replaced never cause a panic.
        #[test]
        fn a_damaged_source_is_an_answer_or_an_error(
            which in any::<prop::sample::Index>(),
            damage in prop::collection::vec((any::<usize>(), 0_usize..40, 0_usize..3, "[(){}\\[\\]\"'/*;,.<=:@a0 \n\u{e9}-]{0,4}"), 1..6),
        ) {
            let all = sources();
            let (platform, mut source) = which.get(&all).clone();
            for (at, length, how, text) in damage {
                let from = cut(&source, at);
                let to = cut(&source, (from + length).min(source.len()));
                let (from, to) = (from.min(to), from.max(to));
                match how {
                    0 => source.replace_range(from..to, &text),
                    1 => { let part = source[from..to].to_string(); source.insert_str(from, &part); }
                    _ => source.truncate(source.len().min(to.max(1))),
                }
                source.truncate(cut(&source, source.len()));
            }
            let analysis = analyze(&given(platform, &source));
            prop_assert!(analysis.score <= 100);
        }

        #[test]
        fn any_text_is_an_answer_or_an_error(source in ".{0,200}", which in 0_usize..24) {
            let analysis = analyze(&given(PLATFORMS[which], &source));
            prop_assert!(analysis.score <= 100);
        }
    }
}
