# Carries out intents: brings about the outcome of one, with the ether that comes along
interface IntentSolver:
    def solve(intent_id: bytes32, instructions: Bytes[4096]): payable

