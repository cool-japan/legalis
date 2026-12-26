// Deploys the library __NAME__ once, and the contracts that use it, linked to it
//
// Needs Hardhat 2 with hardhat-ethers (ethers 6). The file ./linked.json lists the contracts and
// the arguments of their constructors, large numbers as text:
//
//     [{ "contract": "Vault", "arguments": ["1000"] }]
//
// Set LIBRARY_ADDRESS to link to a library that was deployed before. Exits with 1 when anything
// failed.

const fs = require("fs");
const hre = require("hardhat");

const LIBRARY = "__NAME__";
const LIST = "linked.json";

// Whether a contract has a place for the address of the library, and under which name.
async function linkName(name) {
    const { linkReferences } = await hre.artifacts.readArtifact(name);
    for (const [file, libraries] of Object.entries(linkReferences)) {
        if (LIBRARY in libraries) return `${file}:${LIBRARY}`;
    }
    throw new Error(`${name} calls no external function of ${LIBRARY}: there is nothing to link`);
}

async function deployedLibrary() {
    const given = process.env.LIBRARY_ADDRESS;
    if (given) {
        const address = hre.ethers.getAddress(given);
        if ((await hre.ethers.provider.getCode(address)) === "0x") {
            throw new Error(`there is no contract at ${address}`);
        }
        return address;
    }
    const library = await hre.ethers.deployContract(LIBRARY);
    await library.waitForDeployment();
    return library.getAddress();
}

async function main() {
    const list = JSON.parse(fs.readFileSync(LIST, "utf8"));
    if (!Array.isArray(list) || list.length === 0) throw new Error(`${LIST} lists no contract`);
    // Before anything is deployed.
    const names = [];
    for (const { contract } of list) names.push(await linkName(contract));

    const address = await deployedLibrary();
    console.log(`${LIBRARY}: ${address}`);
    for (const [at, entry] of list.entries()) {
        const factory = await hre.ethers.getContractFactory(entry.contract, {
            libraries: { [names[at]]: address },
        });
        const contract = await factory.deploy(...(entry.arguments ?? []));
        await contract.waitForDeployment();
        console.log(`${entry.contract}: ${await contract.getAddress()}`);
    }
}

main().catch((error) => {
    console.error(error);
    process.exitCode = 1;
});
