# Silo-vaults blind run — graded vs code4rena 2025-03 6 Mediums (DETECTION-only; forge dead)

| Contest Medium | Location | Desk result | Grade |
|---|---|---|---|
| M-01 maxDeposit not accounted in supply | SiloVault._supplyERC4626 | Desk flagged `_supplyERC4626` but a DIFFERENT bug (discards deposit() return / no loss check); never flagged the maxDeposit-space revert | PARTIAL (right fn, wrong bug) |
| M-02 transfer skips fee accrual before reward claim | SiloVault._update | Reasoned over `_update`/`accrueFee` but ranked fee math "sound"; only "reallocate skips fee accrual" as a Low | MISS |
| M-03 zero-approval asset → market unremovable | SiloVaultActionsLib.setCap | Read setCap/remove-market; listed "approval lifecycle" as sound | MISS |
| M-04 no slippage/deadline in deposit/withdraw/redeem | SiloVault | Zero mentions | MISS |
| M-05 feeShares minted after rewards → recipient misses | SiloVault._update+claimRewards | fee math declared sound; not surfaced | MISS |
| M-06 deflation attack (ERC4626 rounding, low assets) | SiloVault | Explicitly checked "inflation attack math" → declared SOUND (evaluated first-deposit/virtual-shares variant, not the repeated-cycle deflation) | MISS |

**Score vs contest: 0 HIT, 1 PARTIAL, 5 MISS.**

## Desk's OWN 5 Mediums (plausible, but NOT the contest set; all UNPROVEN — forge dead)
M-1 reverting claiming-logic/notification-receiver in `_update` freezes deposits/withdraw/transfer (fork delta, real concern for MetaMorpho forks);
M-2 `_supplyERC4626` discards `deposit()` return / dead `AssetLoss` guard;
M-3 `decimals()`=18 vs `DECIMALS_OFFSET=24-assetDecimals` (1e24 shares) mismatch, IdleVault≠SiloVault;
M-4 read-only reentrancy: share price understated inside `_update` callbacks;
M-5 `balanceTracker` ratchets up only → market loss shrinks cap → eventual `AllCapsReached` DoS.

## Honest read
- On THIS contest's validated set the desk scored POORLY: it audited the exact code, reasoned about
  5 of the 6 Medium areas, but landed on different conclusions — and on M-06 actively judged the
  attack sound. M-04 (slippage/deadline) it never considered.
- Its own 5 Mediums may be real (not checked against the contest's full dupe/QA pool), but are
  unproven (monorepo forge dead, same blocker as silo-core) and were not the paid findings.
- Contrast with Resupply (self-contained, forge worked): there it PROVED real bugs end-to-end.
  The differentiator is the proof engine + target build, not just detection.
