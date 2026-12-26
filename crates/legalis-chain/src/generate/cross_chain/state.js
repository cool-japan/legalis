// Comparison of the state of __NAME__ on several chains
//
// Reads what the functions without parameters return, at the latest block of each chain. Needs
// ethers 6, the file deployments/multi-chain.json with the addresses, and in the environment the
// RPC address of each chain in it, for example ETHEREUM_RPC. The chains are not read at the same
// moment, so a value that is just changing can differ.
//
// Usage: node state.js [--watch SECONDS]
// Exits with 0 when all values are the same, with 1 when one differs or is unreadable, or when
// the file says that the deployment to a chain failed.
__NOTE__
const fs = require("fs");
const { ethers } = require("ethers");

const FUNCTIONS = [
__FUNCTIONS__];

/// The value as text, or { error }
async function read(contract, name) {
    try {
        const value = await contract.getFunction(name)();
        return { value: JSON.stringify(value, (_, v) => (typeof v === "bigint" ? `${v}` : v)) };
    } catch (error) {
        return { error: error.shortMessage || error.message };
    }
}

async function compare(deployments) {
    const chains = Object.entries(deployments);
    if (chains.length < 2) throw new Error("a comparison needs two chains");
    const abi = new ethers.Interface(FUNCTIONS);
    const names = [];
    abi.forEachFunction((f) => names.push(f.format("sighash")));
    const providers = [];
    const results = {};
    try {
        for (const [chain, { address, rpc, chainId }] of chains) {
            const network = chainId === undefined ? undefined : ethers.Network.from(chainId);
            const provider = new ethers.JsonRpcProvider(rpc, network, { staticNetwork: network });
            providers.push(provider);
            let refusal;
            if (chainId !== undefined) {
                try {
                    const actual = BigInt(await provider.send("eth_chainId", []));
                    if (actual !== BigInt(chainId)) refusal = `the node is on chain ${actual}`;
                } catch (error) {
                    refusal = error.shortMessage || error.message;
                }
            }
            const contract = new ethers.Contract(address, abi, provider);
            results[chain] = {};
            for (const name of names) {
                results[chain][name] = refusal ? { error: refusal } : await read(contract, name);
            }
        }
    } finally {
        for (const provider of providers) provider.destroy();
    }

    const differing = [];
    const unreadable = [];
    for (const name of names) {
        const values = chains.map(([chain]) => ({ chain, ...results[chain][name] }));
        if (values.some((v) => v.error !== undefined)) {
            unreadable.push({ name, values });
        } else if (values.some((v) => v.value !== values[0].value)) {
            differing.push({ name, values });
        }
    }
    return {
        consistent: differing.length === 0 && unreadable.length === 0,
        differing,
        unreadable,
        results,
    };
}

function report({ consistent, differing, unreadable }) {
    for (const [what, found] of [["differs", differing], ["unreadable", unreadable]]) {
        for (const { name, values } of found) {
            console.log(`${name}: ${what}`);
            for (const { chain, value, error } of values) {
                console.log(`  ${chain}: ${error === undefined ? value : `error: ${error}`}`);
            }
        }
    }
    console.log(consistent ? "All values are the same." : "The chains are NOT consistent.");
}

function configured() {
    const { contract, deployments, failures = [] } = JSON.parse(
        fs.readFileSync("deployments/multi-chain.json", "utf8")
    );
    if (contract !== "__NAME__") throw new Error(`the file is about ${contract}`);
    const missing = failures.filter(({ step }) => step === "deploy").map(({ chain }) => chain);
    if (missing.length > 0) {
        throw new Error(`not deployed to ${missing.join(", ")}: there is no state to compare`);
    }
    return Object.fromEntries(
        deployments.map(({ chain, address, chainId }) => {
            const variable = `${chain.toUpperCase()}_RPC`;
            if (!process.env[variable]) throw new Error(`${variable} is not set`);
            return [chain, { address, chainId, rpc: process.env[variable] }];
        })
    );
}

async function main() {
    const deployments = configured();
    const at = process.argv.indexOf("--watch");
    if (at < 0) {
        const result = await compare(deployments);
        report(result);
        return result.consistent;
    }
    const seconds = Number(process.argv[at + 1]);
    if (!(seconds > 0)) throw new Error("--watch needs a number of seconds");
    for (;;) {
        report(await compare(deployments));
        await new Promise((resume) => setTimeout(resume, seconds * 1000));
    }
}

if (require.main === module) {
    main()
        .then((consistent) => process.exit(consistent ? 0 : 1))
        .catch((error) => {
            console.error(error);
            process.exit(1);
        });
}

module.exports = { compare, FUNCTIONS };
