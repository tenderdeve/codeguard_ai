// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {ReserveLogic} from '../../../contracts/protocol/libraries/logic/ReserveLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';

interface IVm {
  function warp(uint256) external;
}

/// Proof that ReserveLogic._updateIndexes nests the variable-borrow-index
/// accrual inside `if (currLiquidityRate > 0)`. When the liquidity rate is zero
/// while variable debt and a variable borrow rate are live (e.g. a 100% reserve
/// factor sends the whole spread to the treasury, leaving suppliers 0%), the
/// variable borrow index is frozen: borrowers accrue no interest, and the
/// treasury accrues nothing either.
contract ProofZeroLiquidityRateFreezesBorrowIndex {
  IVm constant vm = IVm(address(0x7109709ECfa91a80626fF3989D68f67F5b1DD12D));

  DataTypes.ReserveData internal frozen; // currLiquidityRate == 0
  DataTypes.ReserveData internal control; // currLiquidityRate > 0

  uint256 constant RAY = 1e27;
  uint256 constant BORROW_RATE = 1e26; // 10% APR, in ray
  uint256 constant SCALED_DEBT = 1000e18;

  function _cache(uint256 liquidityRate)
    internal
    pure
    returns (DataTypes.ReserveCache memory c)
  {
    c.currLiquidityIndex = RAY;
    c.currVariableBorrowIndex = RAY;
    c.currLiquidityRate = liquidityRate;
    c.currVariableBorrowRate = BORROW_RATE;
    c.currScaledVariableDebt = SCALED_DEBT;
    c.nextScaledVariableDebt = SCALED_DEBT;
    c.reserveFactor = 10000; // 100% reserve factor
    c.reserveLastUpdateTimestamp = 0;
    c.stableDebtLastUpdateTimestamp = 0;
  }

  function testZeroLiquidityRateFreezesVariableBorrowIndex() external {
    vm.warp(365 days); // a full year elapses since the last update

    frozen.liquidityIndex = uint128(RAY);
    frozen.variableBorrowIndex = uint128(RAY);
    control.liquidityIndex = uint128(RAY);
    control.variableBorrowIndex = uint128(RAY);

    DataTypes.ReserveCache memory cFrozen = _cache(0);
    ReserveLogic.updateState(frozen, cFrozen);

    DataTypes.ReserveCache memory cControl = _cache(1e25); // any positive rate
    ReserveLogic.updateState(control, cControl);

    // Control: with a positive liquidity rate the variable borrow index accrues
    // normally over the same year at the same borrow rate.
    require(control.variableBorrowIndex > uint128(RAY), 'control index did not accrue');
    require(control.accruedToTreasury > 0, 'control treasury did not accrue');

    // Bug: a zero liquidity rate freezes the variable borrow index, so a year of
    // 10% variable borrowing costs the borrower exactly nothing.
    require(frozen.variableBorrowIndex == uint128(RAY), 'borrow index accrued after all');
    require(cFrozen.nextVariableBorrowIndex == RAY, 'cached index accrued after all');

    // The reserve factor cannot recover it either: debt accrued is measured from
    // the same frozen index, so it computes as zero.
    require(frozen.accruedToTreasury == 0, 'treasury accrued after all');
  }
}
