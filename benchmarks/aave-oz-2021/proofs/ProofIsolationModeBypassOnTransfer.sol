// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {SupplyLogic} from '../../../contracts/protocol/libraries/logic/SupplyLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {UserConfiguration} from '../../../contracts/protocol/libraries/configuration/UserConfiguration.sol';

/// Proof that SupplyLogic.finalizeTransfer enables an isolated (debt-ceiling)
/// asset as collateral for a recipient who already holds other collateral,
/// which executeSupply explicitly refuses to do. Receiving the aToken by
/// transfer therefore escapes isolation mode entirely.
contract ProofIsolationModeBypassOnTransfer {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;
  using UserConfiguration for DataTypes.UserConfigurationMap;

  mapping(address => DataTypes.ReserveData) internal reserves;
  mapping(uint256 => address) internal reservesList;
  mapping(uint8 => DataTypes.EModeCategory) internal eModeCategories;
  mapping(address => DataTypes.UserConfigurationMap) internal usersConfig;

  address constant NORMAL = address(0xA1); // ordinary collateral, no debt ceiling
  address constant ISOLATED = address(0xB2); // isolated asset, debt ceiling > 0
  address constant FROM = address(0xF001);
  address constant TO = address(0x7001);

  uint256 constant DEBT_CEILING = 100000; // 1000.00, DEBT_CEILING_DECIMALS == 2

  function testIsolatedAssetBecomesCollateralViaATokenTransfer() external {
    // --- reserve 0: ordinary asset, no debt ceiling ---
    DataTypes.ReserveConfigurationMap memory normalCfg;
    normalCfg.setDecimals(18);
    normalCfg.setActive(true);
    reserves[NORMAL].configuration = normalCfg;
    reserves[NORMAL].id = 0;
    reservesList[0] = NORMAL;

    // --- reserve 1: isolated asset, debt ceiling set ---
    DataTypes.ReserveConfigurationMap memory isoCfg;
    isoCfg.setDecimals(18);
    isoCfg.setActive(true);
    isoCfg.setDebtCeiling(DEBT_CEILING);
    reserves[ISOLATED].configuration = isoCfg;
    reserves[ISOLATED].id = 1;
    reservesList[1] = ISOLATED;

    // Recipient already uses the ordinary asset as collateral.
    usersConfig[TO].setUsingAsCollateral(0, true);
    // Sender holds no collateral and no debt, so the health-factor branch of
    // finalizeTransfer (which would need a live oracle) is not taken.
    require(usersConfig[FROM].isEmpty(), 'sender config must be empty');

    // --- Baseline: what executeSupply would decide for this same recipient ---
    // executeSupply gate:
    //   (!isolationModeActive && debtCeiling == 0) || !isUsingAsCollateralAny()
    (bool preIso, , ) = usersConfig[TO].getIsolationModeState(reserves, reservesList);
    bool supplyWouldEnable = ((!preIso &&
      reserves[ISOLATED].configuration.getDebtCeiling() == 0) ||
      !usersConfig[TO].isUsingAsCollateralAny());
    require(!supplyWouldEnable, 'direct supply would have enabled it too - no divergence');

    // Sanity: the isolated asset is not yet collateral for the recipient.
    require(!usersConfig[TO].isUsingAsCollateral(1), 'isolated asset already collateral');

    // --- The transfer path ---
    SupplyLogic.finalizeTransfer(
      reserves,
      reservesList,
      eModeCategories,
      usersConfig,
      DataTypes.FinalizeTransferParams({
        asset: ISOLATED,
        from: FROM,
        to: TO,
        amount: 1e18,
        balanceFromBefore: 1e18,
        balanceToBefore: 0, // recipient's first unit of this aToken
        reservesCount: 2,
        oracle: address(0),
        fromEModeCategory: 0,
        toEModeCategory: 0
      })
    );

    // finalizeTransfer only checks `!isolationModeActive`, so it enables the
    // isolated asset as collateral - the thing executeSupply just refused.
    require(
      usersConfig[TO].isUsingAsCollateral(1),
      'isolated asset was not enabled - no bypass'
    );

    // Consequence: the recipient now has TWO collaterals, one of them isolated.
    // getIsolationModeState requires exactly one collateral, so it now reports
    // "not in isolation mode" - which is the flag validateBorrow uses to decide
    // whether to enforce the debt ceiling and the stablecoin-only category, and
    // the flag executeBorrow uses to decide whether to grow
    // isolationModeTotalDebt. All three are now skipped for this user.
    (bool postIso, , ) = usersConfig[TO].getIsolationModeState(reserves, reservesList);
    require(!postIso, 'still reported as isolation mode');
    require(usersConfig[TO].isUsingAsCollateral(0), 'ordinary collateral lost');
    require(!usersConfig[TO].isUsingAsCollateralOne(), 'expected two collaterals');
  }
}
