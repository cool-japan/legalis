// Deployment of __NAME__ to several chains
//
// Needs Hardhat with hardhat-ethers (ethers 6) and hardhat-verify, and in the environment
// PRIVATE_KEY and the RPC address of each chain to deploy to. A chain without an address is
// left out. Arguments of the constructor are the array that ./arguments.js exports, if there is
// such a file. The verification uses the networks of the Hardhat configuration, which need the
// names below.
//
// Writes deployments/multi-chain.json. Exits with 1 when anything failed.

const { execFileSync } = require("child_process");
const fs = require("fs");
const path = require("path");
const { ethers } = require("hardhat");

const CONTRACT = "__NAME__";
const CONFIRMATIONS = 3;
const ARGUMENTS_FILE = path.resolve("arguments.js");

const CHAINS = {
    ethereum: { chainId: 1, rpc: process.env.ETHEREUM_RPC },
    polygon: { chainId: 137, rpc: process.env.POLYGON_RPC },
    arbitrum: { chainId: 42161, rpc: process.env.ARBITRUM_RPC },
    optimism: { chainId: 10, rpc: process.env.OPTIMISM_RPC },
    base: { chainId: 8453, rpc: process.env.BASE_RPC },
};

async function deploy(chain, { chainId, rpc }, constructorArguments) {
    const provider = new ethers.JsonRpcProvider(rpc);
    try {
        const network = await provider.getNetwork();
        if (network.chainId !== BigInt(chainId)) {
            throw new Error(`the node is on chain ${network.chainId}, not ${chainId}`);
        }
        const wallet = new ethers.Wallet(process.env.PRIVATE_KEY, provider);
        const factory = await ethers.getContractFactory(CONTRACT, wallet);
        const contract = await factory.deploy(...constructorArguments);
        const transaction = contract.deploymentTransaction();
        console.log(`${chain}: sent ${transaction.hash}`);
        const receipt = await transaction.wait(CONFIRMATIONS);
        if (receipt === null || receipt.status !== 1) {
            throw new Error(`transaction ${transaction.hash} failed`);
        }
        console.log(`${chain}: deployed to ${receipt.contractAddress}`);
        return {
            chain,
            chainId,
            address: receipt.contractAddress,
            txHash: receipt.hash,
            blockNumber: receipt.blockNumber,
            verified: false,
        };
    } finally {
        provider.destroy();
    }
}

function verify(chain, address) {
    const given = fs.existsSync(ARGUMENTS_FILE) ? ["--constructor-args", ARGUMENTS_FILE] : [];
    execFileSync("npx", ["hardhat", "verify", "--network", chain, ...given, address], {
        stdio: "inherit",
    });
}

async function main() {
    if (!process.env.PRIVATE_KEY) throw new Error("PRIVATE_KEY is not set");
    const constructorArguments = fs.existsSync(ARGUMENTS_FILE) ? require(ARGUMENTS_FILE) : [];
    const chosen = Object.entries(CHAINS).filter(([, chain]) => chain.rpc);
    if (chosen.length === 0) throw new Error("no RPC address is set, for example ETHEREUM_RPC");

    const deployments = [];
    const failures = [];
    for (const [name, chain] of chosen) {
        try {
            deployments.push(await deploy(name, chain, constructorArguments));
        } catch (error) {
            failures.push({ chain: name, step: "deploy", reason: error.message });
        }
    }
    for (const deployment of deployments) {
        try {
            verify(deployment.chain, deployment.address);
            deployment.verified = true;
        } catch (error) {
            failures.push({ chain: deployment.chain, step: "verify", reason: error.message });
        }
    }

    const skipped = Object.keys(CHAINS).filter((name) => !CHAINS[name].rpc);
    const result = {
        timestamp: new Date().toISOString(),
        contract: CONTRACT,
        deployments,
        failures,
        skipped,
    };
    fs.mkdirSync("deployments", { recursive: true });
    fs.writeFileSync("deployments/multi-chain.json", JSON.stringify(result, null, 2));

    console.log(`Deployed to ${deployments.length} of ${chosen.length} chains`);
    for (const { chain, step, reason } of failures) {
        console.error(`${chain}: ${step} failed: ${reason}`);
    }
    return failures.length === 0;
}

main()
    .then((complete) => process.exit(complete ? 0 : 1))
    .catch((error) => {
        console.error(error);
        process.exit(1);
    });
