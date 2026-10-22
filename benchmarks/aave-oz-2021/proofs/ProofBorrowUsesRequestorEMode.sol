// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {GenericLogic} from '../../../contracts/protocol/libraries/logic/GenericLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {UserConfiguration} from '../../../contracts/protocol/libraries/configuration/UserConfiguration.sol';

contract FlatOracleMock {
  function getAssetPrice(address) external pure returns (uint256) {
    return 1e8;
  }
}

contract ScaledTokenMock2 {
  function scaledBalanceOf(address) external pure returns (uint256) {
    return 1e18;
  }

  function balanceOf(address) external pure returns (uint256) {
    return 0;
  }
}

/// Pool.borrow() forwards `_usersEModeCategory[msg.sender]` while forwarding
/// `_usersConfig[onBehalfOf]` and `onBehalfOf` as the account under assessment.
/// Pool.flashLoan() forwards `_usersEModeCategory[onBehalfOf]` for the same
/// downstream call, so the two entry points disagree.
///
/// This proves the substituted parameter is not cosmetic: the identical account
/// and collateral are assessed with materially different ltv and liquidation
/// threshold depending purely on which address's eMode category is supplied.
contract ProofBorrowUsesRequestorEMode {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;
  using UserConfiguration for DataTypes.UserConfigurationMap;

  mapping(address => DataTypes.ReserveData) internal reserves;
  mapping(uint256 => address) internal reservesList;
  mapping(uint8 => DataTypes.EModeCategory) internal eModeCategories;

  DataTypes.UserConfigurationMap internal onBehalfOfConfig;

  address constant ASSET = address(0x0A);
  address constant ON_BEHALF_OF = address(0xB0B); // in eMode category 0
  uint8 constant DELEGATEE_EMODE = 1; // the requestor's category
  uint256 constant RAY = 1e27;

  function testRequestorEModeInflatesOnBehalfOfBorrowingPower() external {
    FlatOracleMock oracle = new FlatOracleMock();
    ScaledTokenMock2 tok = new ScaledTokenMock2();

    // A high-leverage eMode category, e.g. correlated stablecoins.
    eModeCategories[DELEGATEE_EMODE] = DataTypes.EModeCategory({
      ltv: 9700,
      liquidationThreshold: 9750,
      liquidationBonus: 10100,
      priceSource: address(0), // no price override - isolate the ltv effect
      label: 'stables'
    });

    // The collateral IS a member of that category, with far stricter standalone
    // risk parameters.
    DataTypes.ReserveConfigurationMap memory cfg;
    cfg.setDecimals(18);
    cfg.setActive(true);
    cfg.setLtv(5000);
    cfg.setLiquidationThreshold(6000);
    cfg.setEModeCategory(DELEGATEE_EMODE);

    reserves[ASSET].configuration = cfg;
    reserves[ASSET].id = 0;
    reserves[ASSET].liquidityIndex = uint128(RAY);
    reserves[ASSET].currentLiquidityRate = 0;
    reserves[ASSET].lastUpdateTimestamp = uint40(block.timestamp);
    reserves[ASSET].aTokenAddress = address(tok);
    reserves[ASSET].stableDebtTokenAddress = address(tok);
    reserves[ASSET].variableDebtTokenAddress = address(tok);
    reservesList[0] = ASSET;

    onBehalfOfConfig.setUsingAsCollateral(0, true);

    // What Pool.borrow actually passes: the REQUESTOR's eMode category.
    (uint256 collateral, , uint256 ltvAsRequestor, uint256 thrAsRequestor, , ) = GenericLogic
      .calculateUserAccountData(
        reserves,
        reservesList,
        eModeCategories,
        DataTypes.CalculateUserAccountDataParams(
          onBehalfOfConfig,
          1,
          ON_BEHALF_OF,
          address(oracle),
          DELEGATEE_EMODE
        )
      );

    // What it should pass, and what Pool.flashLoan does pass: onBehalfOf's own
    // category, which is 0.
    (, , uint256 ltvCorrect, uint256 thrCorrect, , ) = GenericLogic.calculateUserAccountData(
      reserves,
      reservesList,
      eModeCategories,
      DataTypes.CalculateUserAccountDataParams(
        onBehalfOfConfig,
        1,
        ON_BEHALF_OF,
        address(oracle),
        0
      )
    );

    require(collateral == 1e8, 'collateral baseline wrong');

    // Correct assessment: the reserve's own parameters.
    require(ltvCorrect == 5000, 'correct ltv wrong');
    require(thrCorrect == 6000, 'correct threshold wrong');

    // Assessment actually used by the borrow path: the category's parameters.
    require(ltvAsRequestor == 9700, 'requestor eMode ltv not applied');
    require(thrAsRequestor == 9750, 'requestor eMode threshold not applied');

    // Borrowing power against the same collateral, computed both ways.
    uint256 borrowableAsRequestor = GenericLogic.calculateAvailableBorrows(
      collateral,
      0,
      ltvAsRequestor
    );
    uint256 borrowableCorrect = GenericLogic.calculateAvailableBorrows(collateral, 0, ltvCorrect);

    require(borrowableAsRequestor > borrowableCorrect, 'no inflation of borrowing power');
    // 97% vs 50% LTV - the delegator can be loaded with nearly double the debt
    // their own eMode status permits.
    require(
      borrowableAsRequestor * 100 >= borrowableCorrect * 190,
      'inflation smaller than expected'
    );
  }
}
