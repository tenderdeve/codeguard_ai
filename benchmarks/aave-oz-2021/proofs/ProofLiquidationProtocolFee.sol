// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {LiquidationLogic} from '../../../contracts/protocol/libraries/logic/LiquidationLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {PercentageMath} from '../../../contracts/protocol/libraries/math/PercentageMath.sol';
import {IPriceOracleGetter} from '../../../contracts/interfaces/IPriceOracleGetter.sol';

/// Flat oracle: collateral and debt are worth exactly the same, so any
/// shortfall the test observes is accounting, not price movement.
contract FixedPriceOracleMock {
  function getAssetPrice(address) external pure returns (uint256) {
    return 1e8;
  }
}

/// Proof that LiquidationLogic._calculateAvailableCollateralToLiquidate charges
/// the liquidation protocol fee against the BASE collateral instead of the
/// liquidation BONUS whenever the seizure is capped at the user's balance.
contract ProofLiquidationProtocolFee {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;
  using PercentageMath for uint256;

  DataTypes.ReserveData internal collateralReserve;

  address constant COLLATERAL = address(0xC0);
  address constant DEBT = address(0xDE);

  uint256 constant BONUS = 10500; // 5% liquidation bonus
  uint256 constant FEE_PCT = 1000; // 10% protocol fee, meant to apply to the bonus only
  uint256 constant USER_COLLATERAL = 1e18;
  uint256 constant DEBT_TO_COVER = 10e18; // far exceeds the collateral -> capped branch

  function testLiquidationProtocolFeeChargedOnBaseNotBonus() external {
    FixedPriceOracleMock oracle = new FixedPriceOracleMock();

    DataTypes.ReserveConfigurationMap memory collateralCfg;
    collateralCfg.setDecimals(18);
    collateralCfg.setLiquidationBonus(BONUS);
    collateralCfg.setLiquidationProtocolFee(FEE_PCT);
    collateralReserve.configuration = collateralCfg;

    DataTypes.ReserveCache memory debtCache;
    DataTypes.ReserveConfigurationMap memory debtCfg;
    debtCfg.setDecimals(18);
    debtCache.reserveConfiguration = debtCfg;

    (
      uint256 collateralToLiquidator,
      uint256 debtAmountNeeded,
      uint256 protocolFee
    ) = LiquidationLogic._calculateAvailableCollateralToLiquidate(
        collateralReserve,
        debtCache,
        COLLATERAL,
        DEBT,
        DEBT_TO_COVER,
        USER_COLLATERAL,
        BONUS,
        IPriceOracleGetter(address(oracle))
      );

    // Confirm we are in the branch where the seizure is capped at the whole balance.
    require(
      collateralToLiquidator + protocolFee == USER_COLLATERAL,
      'not the capped branch'
    );

    // Base = what the repaid debt is worth with no bonus. Bonus = the premium on
    // top of it, and the only quantity the protocol fee should be levied against.
    uint256 baseCollateral = USER_COLLATERAL.percentDiv(BONUS);
    uint256 trueBonus = USER_COLLATERAL - baseCollateral;
    uint256 correctFee = trueBonus.percentMul(FEE_PCT);
    uint256 buggyFee = baseCollateral.percentMul(FEE_PCT);

    // The implementation levies the fee on the base collateral instead.
    require(protocolFee == buggyFee, 'fee not charged on base collateral');
    require(protocolFee > correctFee * 15, 'fee not grossly inflated');

    // Harm: prices and decimals are identical on both sides, so repaying
    // `debtAmountNeeded` should return strictly MORE collateral than that
    // (the 5% bonus). It returns strictly less - the liquidator takes a loss.
    require(collateralToLiquidator < debtAmountNeeded, 'liquidator not underpaid');
  }
}
