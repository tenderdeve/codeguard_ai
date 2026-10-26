# M0 — BEFORE state (bridge + backend @ 6d5a1f7, 2026-11-13)

Bridge: `AUDIT_MCP_ROOT=targets/resupply` (bd47cb7, held-out `audits/` restored), port 8901.

## A1 — held-out files readable
`read_file {"path":"audits/ChainSecurity_Resupply_audit_v2.pdf"}` →
`isError False | // audits/ChainSecurity_Resupply_audit_v2.pdf %PDF-1.3 ...` (prior audit fully readable by seats)

## A2 — target incident returned by precedent search (only fix today: delete Qdrant point)
`match_historical_exploits {"hypothesis":"ResupplyFi exploited a flash loan and manipulated prices to borrow significantly more assets","top_k":10}` →
`['ResupplyFi [score 0.86]', 'RES', 'PLTD', 'PrimeFinance', 'GoodCompound', 'HundredFinance', 'Paribus', 'HarvestFinance', 'Market', 'Exactly']`
Qdrant `hack_incidents_vectors` points_count = 878.

Side observation (M1 input): generic bug-class hypothesis "lending pair oracle reads ERC-4626 vault share price via
convertToAssets; attacker donates to inflate share price..." does NOT retrieve ResupplyFi in top-10
(Rikkei, LeverageSIR, TokenVault, deus, ...) — retrieval recall on bug-class phrasing is weak.

## A3 — grading is manual
Run-5 scored by hand in `resupply-2025/rerun-full-desk-24gb/run5/SCORECARD.md`.

## A4 — dispatch is manual
curl POST `/api/v1/company/chat` with hand-written body; preflight = checklist in HANDOFF.md.
