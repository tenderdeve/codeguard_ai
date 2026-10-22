// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {DefaultReserveInterestRateStrategy} from '../../../contracts/protocol/pool/DefaultReserveInterestRateStrategy.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {IPoolAddressesProvider} from '../../../contracts/interfaces/IPoolAddressesProvider.sol';

contract LiquidityTokenM {
  function balanceOf(address) external pure returns (uint256) {
    return 100e18;
  }
}

/// PoolConfigurator.setReserveFactor forwards straight to
/// ReserveConfiguration.setReserveFactor, whose only bound is
/// MAX_VALID_RESERVE_FACTOR == 65535 - not PERCENTAGE_FACTOR (10000).
/// DefaultReserveInterestRateStrategy then evaluates
///   PercentageMath.PERCENTAGE_FACTOR - params.reserveFactor
/// in checked arithmetic, so any reserve factor above 100% makes every
/// calculateInterestRates call revert. updateInterestRates is on the supply,
/// withdraw, borrow, repay and liquidate paths, so the reserve is bricked.
///
/// Note the inconsistency: updateBridgeProtocolFee and
/// updateFlashloanPremiumTotal DO require `< PERCENTAGE_FACTOR`.
contract ProofUnboundedReserveFactorBricksReserve {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;

  uint256 constant RAY = 1e27;

  DefaultReserveInterestRateStrategy internal strategy;
  address internal reserve;
  address internal aToken;

  function _params(uint256 reserveFactor)
    internal
    view
    returns (DataTypes.CalculateInterestRatesParams memory)
  {
    return
      DataTypes.CalculateInterestRatesParams({
        unbacked: 0,
        liquidityAdded: 0,
        liquidityTaken: 0,
        totalStableDebt: 0,
        totalVariableDebt: 100e18,
        averageStableBorrowRate: 0,
        reserveFactor: reserveFactor,
        reserve: reserve,
        aToken: aToken
      });
  }

  function testReserveFactorAbove100PercentRevertsRateCalculation() external {
    reserve = address(new LiquidityTokenM());
    aToken = address(new LiquidityTokenM());

    strategy = new DefaultReserveInterestRateStrategy(
      IPoolAddressesProvider(address(0)),
      (RAY * 8) / 10, // optimal utilisation 80%
      0, // base variable borrow rate
      (RAY * 4) / 100, // variable slope 1
      (RAY * 75) / 100, // variable slope 2
      (RAY * 2) / 100, // stable slope 1
      (RAY * 75) / 100, // stable slope 2
      (RAY * 1) / 100, // base stable rate offset
      (RAY * 8) / 100, // stable rate excess offset
      (RAY * 2) / 10 // optimal stable to total debt ratio
    );

    // The configuration bitmask happily stores a reserve factor far above 100%.
    DataTypes.ReserveConfigurationMap memory cfg;
    cfg.setReserveFactor(65535);
    require(cfg.getReserveFactor() == 65535, 'config rejected >100% reserve factor');

    // 100% exactly is the boundary and still works: suppliers simply earn zero.
    (uint256 liquidityRate, , ) = strategy.calculateInterestRates(_params(10000));
    require(liquidityRate == 0, 'expected zero liquidity rate at 100%');

    // One basis point beyond, the subtraction underflows and the call reverts.
    bool reverted;
    try strategy.calculateInterestRates(_params(10001)) {
      reverted = false;
    } catch {
      reverted = true;
    }
    require(reverted, 'reserve factor 10001 did not revert');

    // And at the maximum the bitmask permits.
    try strategy.calculateInterestRates(_params(65535)) {
      reverted = false;
    } catch {
      reverted = true;
    }
    require(reverted, 'reserve factor 65535 did not revert');
  }
}
