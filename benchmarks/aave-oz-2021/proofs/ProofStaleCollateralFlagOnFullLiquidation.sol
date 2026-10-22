// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {LiquidationLogic} from '../../../contracts/protocol/libraries/logic/LiquidationLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {IPriceOracleGetter} from '../../../contracts/interfaces/IPriceOracleGetter.sol';

contract FixedPriceOracleMock2 {
  function getAssetPrice(address) external pure returns (uint256) {
    return 1e8;
  }
}

/// Proof that executeLiquidationCall's
///   if (vars.maxCollateralToLiquidate == vars.userCollateralBalance)
/// test can never fire when a liquidation protocol fee is configured, because
/// _calculateAvailableCollateralToLiquidate returns the collateral amount ALREADY
/// NET of that fee. A user whose entire collateral is seized therefore keeps
/// usingAsCollateral set on a reserve where their balance is now zero.
contract ProofStaleCollateralFlagOnFullLiquidation {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;

  DataTypes.ReserveData internal collateralReserve;

  address constant COLLATERAL = address(0xC0);
  address constant DEBT = address(0xDE);

  uint256 constant BONUS = 10500;
  uint256 constant FEE_PCT = 1000;
  uint256 constant USER_COLLATERAL = 1e18;
  uint256 constant DEBT_TO_COVER = 10e18; // forces full seizure of the collateral

  function testFullSeizureNeverEqualsUserBalanceWhenFeeIsSet() external {
    FixedPriceOracleMock2 oracle = new FixedPriceOracleMock2();

    DataTypes.ReserveConfigurationMap memory collateralCfg;
    collateralCfg.setDecimals(18);
    collateralCfg.setLiquidationBonus(BONUS);
    collateralCfg.setLiquidationProtocolFee(FEE_PCT);
    collateralReserve.configuration = collateralCfg;

    DataTypes.ReserveCache memory debtCache;
    DataTypes.ReserveConfigurationMap memory debtCfg;
    debtCfg.setDecimals(18);
    debtCache.reserveConfiguration = debtCfg;

    (uint256 maxCollateralToLiquidate, , uint256 protocolFee) = LiquidationLogic
      ._calculateAvailableCollateralToLiquidate(
        collateralReserve,
        debtCache,
        COLLATERAL,
        DEBT,
        DEBT_TO_COVER,
        USER_COLLATERAL,
        BONUS,
        IPriceOracleGetter(address(oracle))
      );

    // The whole balance really is consumed: liquidator share + treasury fee.
    require(protocolFee > 0, 'no protocol fee configured');
    require(
      maxCollateralToLiquidate + protocolFee == USER_COLLATERAL,
      'full balance not consumed'
    );

    // But the value executeLiquidationCall compares against the user balance is
    // only the liquidator's share, so the equality - and with it the
    // setUsingAsCollateral(id, false) and ReserveUsedAsCollateralDisabled event -
    // never happens. The user keeps the collateral bit on a zero balance.
    require(
      maxCollateralToLiquidate != USER_COLLATERAL,
      'equality holds - flag would be cleared correctly'
    );
  }
}
