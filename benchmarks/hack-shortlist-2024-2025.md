# Benchmark shortlist — 2024-2025 hacks (for blind audit tests)

Tags: CODE = catchable by reading Solidity; PARTIAL = code smell + context; OFF-CHAIN = not a code catch (exclude).
PoC paths confirmed in SunWeb3Sec/DeFiHackLabs (Foundry-native, forks mainnet) — exact vulnerable source reachable from each PoC.

## 2024
1. Socket/Bungee (Jan) ~$3.3M — arbitrary-call/approval-injection — CODE — PoC 2024-01/SocketGateway_exp.sol
2. Seneca (Feb) ~$6.4M — arbitrary external call — CODE — easy(1 contract Chamber) — 2024-02/Seneca_exp.sol
3. WooFi (Mar) ~$8.75M — oracle/flashloan price-manip — PARTIAL — 2024-03/Woofi_exp.sol
4. Pike (Apr) ~$1.6M — upgradeable-init/storage-collision — PARTIAL — 2024-04/PikeFinance_exp.sol
5. Hedgey (Apr) ~$44.7M — missing-validation/accounting — CODE — 2024-04/HedgeyFinance_exp.sol
6. Sonne (May) ~$20M — precision/rounding (empty-market donation) — PARTIAL — 2024-05/Sonne_exp.sol
7. Velocore (Jun) ~$6.8M — arithmetic overflow + missing caller check — CODE — 2024-06/Velocore_exp.sol
8. UwU Lend (Jun) ~$19-23M — oracle-manip via flashloan — PARTIAL — 2024-06/UwuLend_First_exp.sol
9. DoughFina (Jul) ~$1.8M — arbitrary-call/input-validation — CODE — 2024-07/DoughFina_exp.sol
10. Convergence (Aug) ~$210K — missing-validation/arbitrary-mint — CODE — 2024-08/Convergence_exp.sol
11. Penpie (Sep) ~$27M — reentrancy — CODE — 2024-09/Penpiexyzio_exp.sol
12. Onyx (Sep) ~$3.8M — rounding + input-validation — PARTIAL/CODE — 2024-09/OnyxDAO_exp.sol
13. Radiant (Oct) ~$50M — key/multisig compromise — OFF-CHAIN (exclude)
14. Polter (Nov) ~$8-12M — oracle-manip via flashloan — PARTIAL — 2024-11/PolterFinance_exploit.sol

## 2025
15. Bybit (Feb) ~$1.4B — front-end/signer compromise — OFF-CHAIN (exclude)
16. Abracadabra (Mar) ~$13M — logic/solvency-check-ordering — CODE/PARTIAL — 2025-03/MIMSpell3_exp.sol (verify file)
17. Cork (May) ~$12M — hook missing-auth + pricing — CODE/PARTIAL — 2025-05/Corkprotocol_exp.sol
18. Silo (Jun) ~$545K — arbitrary-call/missing-validation — CODE — 2025-06/SiloFinance_exp.sol
19. GMX V1 (Jul) ~$42M — cross-contract reentrancy — CODE/PARTIAL — 2025-07/gmx_exp.sol
20. SuperRare (Jul) ~$730K — access-control inverted !=/== — CODE — easy(1 contract) — 2025-07/SuperRare_exp.sol

## Recommended starting set (6, spans 6 bug classes)
SuperRare (access-control) · Penpie (reentrancy) · Seneca (arbitrary-call) · Velocore (overflow+caller-check) · Sonne (rounding/donation) · Cork (hook-auth)

Done already (exclude): Balancer V2, Aave V3, Resupply.
