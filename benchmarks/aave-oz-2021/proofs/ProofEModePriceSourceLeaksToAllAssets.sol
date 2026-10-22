// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {GenericLogic} from '../../../contracts/protocol/libraries/logic/GenericLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {UserConfiguration} from '../../../contracts/protocol/libraries/configuration/UserConfiguration.sol';

/// Prices OUTSIDE_ASSET at 1e8 and the eMode category's price source at 2e8.
contract MultiPriceOracleMock {
  address public immutable priceSource;

  constructor(address _priceSource) {
    priceSource = _priceSource;
  }

  function getAssetPrice(address asset) external view returns (uint256) {
    if (asset == priceSource) return 2e8;
    return 1e8;
  }
}

contract ScaledTokenMock {
  function scaledBalanceOf(address) external pure returns (uint256) {
    return 1e18;
  }

  function balanceOf(address) external pure returns (uint256) {
    return 0;
  }
}

/// Proof that GenericLogic.calculateUserAccountData applies the eMode category's
/// priceSource to EVERY reserve it scans, including reserves that are not in
/// that eMode category. The ltv / liquidationThreshold selection correctly gates
/// on `eModeAssetCategory == userEModeCategory`; the price selection does not.
contract ProofEModePriceSourceLeaksToAllAssets {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;
  using UserConfiguration for DataTypes.UserConfigurationMap;

  mapping(address => DataTypes.ReserveData) internal reserves;
  mapping(uint256 => address) internal reservesList;
  mapping(uint8 => DataTypes.EModeCategory) internal eModeCategories;

  DataTypes.UserConfigurationMap internal userConfig;

  address constant OUTSIDE_ASSET = address(0x0A); // eMode category 0 - NOT the user's category
  address constant PRICE_SOURCE = address(0x5C); // the eMode category's price source
  address constant USER = address(0xB0B);

  uint8 constant USER_EMODE = 1;
  uint256 constant RAY = 1e27;

  function testEModePriceSourceAppliedToAssetOutsideTheCategory() external {
    MultiPriceOracleMock oracle = new MultiPriceOracleMock(PRICE_SOURCE);
    ScaledTokenMock tok = new ScaledTokenMock();

    // eMode category 1 carries its own price source.
    eModeCategories[USER_EMODE] = DataTypes.EModeCategory({
      ltv: 9000,
      liquidationThreshold: 9500,
      liquidationBonus: 10100,
      priceSource: PRICE_SOURCE,
      label: 'stables'
    });

    // The only reserve the user holds is in eMode category 0, i.e. NOT in the
    // user's eMode category 1.
    DataTypes.ReserveConfigurationMap memory cfg;
    cfg.setDecimals(18);
    cfg.setActive(true);
    cfg.setLtv(5000);
    cfg.setLiquidationThreshold(6000);
    cfg.setEModeCategory(0);

    reserves[OUTSIDE_ASSET].configuration = cfg;
    reserves[OUTSIDE_ASSET].id = 0;
    reserves[OUTSIDE_ASSET].liquidityIndex = uint128(RAY);
    reserves[OUTSIDE_ASSET].currentLiquidityRate = 0;
    reserves[OUTSIDE_ASSET].lastUpdateTimestamp = uint40(block.timestamp);
    reserves[OUTSIDE_ASSET].aTokenAddress = address(tok);
    reserves[OUTSIDE_ASSET].stableDebtTokenAddress = address(tok);
    reserves[OUTSIDE_ASSET].variableDebtTokenAddress = address(tok);
    reservesList[0] = OUTSIDE_ASSET;

    userConfig.setUsingAsCollateral(0, true);

    // --- with the user in eMode category 1 ---
    (uint256 collateralInEMode, , , uint256 thresholdInEMode, , ) = GenericLogic
      .calculateUserAccountData(
        reserves,
        reservesList,
        eModeCategories,
        DataTypes.CalculateUserAccountDataParams(
          userConfig,
          1,
          USER,
          address(oracle),
          USER_EMODE
        )
      );

    // --- same state, user NOT in eMode (the correct pricing for this asset) ---
    (uint256 collateralNoEMode, , , uint256 thresholdNoEMode, , ) = GenericLogic
      .calculateUserAccountData(
        reserves,
        reservesList,
        eModeCategories,
        DataTypes.CalculateUserAccountDataParams(userConfig, 1, USER, address(oracle), 0)
      );

    // 1 unit of an 18-decimal asset, so the base-currency value IS the price.
    require(collateralNoEMode == 1e8, 'baseline collateral mispriced');

    // The asset is not in category 1, so its liquidation threshold is correctly
    // taken from the reserve itself - the category's 9500 is NOT applied.
    require(thresholdInEMode == 6000, 'threshold unexpectedly took eMode value');
    require(thresholdNoEMode == 6000, 'baseline threshold wrong');

    // But its PRICE was taken from the category's price source anyway, doubling
    // the collateral the protocol believes this user has.
    require(collateralInEMode == 2e8, 'eMode price source was not applied');
    require(
      collateralInEMode == collateralNoEMode * 2,
      'no divergence between eMode and non-eMode pricing'
    );
  }
}
