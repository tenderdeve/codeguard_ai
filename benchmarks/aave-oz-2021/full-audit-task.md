# Full audit task — Aave V3 core (whole protocol, OZ commit 14f6148)

**Title:** Full audit — Aave V3 core (whole protocol, OZ commit)

**Note (paste into the task):**
Audit the ENTIRE Aave V3 core protocol at this commit — every file under
contracts/protocol/ (36: pool, tokenization incl. VariableDebtToken &
StableDebtToken, all logic libs incl. EModeLogic/GenericLogic/FlashLoanLogic/
BorrowLogic, configuration, math, upgradeability). Use list_contracts then
read_file in batches. Call match_historical_exploits per area.

Specifically hunt:
 (1) debt-token mint using requestor state instead of onBehalfOf;
 (2) eMode category handling in the borrow path;
 (3) isolation-mode debt tracking on liquidation;
 (4) fee-on-transfer / actual-received vs requested amounts on supply.

Correctness / accounting / cross-function-state bugs over style; oracle price
manipulation is OUT OF SCOPE. For every critical/high, write a Foundry PoC via
create_proof_of_code_and_test and only rank critical if it passes — no proof,
no critical. Report each finding: severity, file+function, root cause,
precedent echo (or honestly "none"), proof status. Enumerate broadly first,
then prove the serious ones.
