// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {LiquidationLogic} from '../../../contracts/protocol/libraries/logic/LiquidationLogic.sol';
import {BorrowLogic} from '../../../contracts/protocol/libraries/logic/BorrowLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {UserConfiguration} from '../../../contracts/protocol/libraries/configuration/UserConfiguration.sol';

contract OracleM {
  function getAssetPrice(address) external pure returns (uint256) {
    return 1e8;
  }
}

contract ATokenM {
  function balanceOf(address) external pure returns (uint256) {
    return 2e18;
  }

  function scaledBalanceOf(address) external pure returns (uint256) {
    return 1e18;
  }

  function totalSupply() external pure returns (uint256) {
    return 100e18;
  }

  function burn(
    address,
    address,
    uint256,
    uint256
  ) external {}

  function transferOnLiquidation(
    address,
    address,
    uint256
  ) external {}

  function handleRepayment(address, uint256) external {}

  function RESERVE_TREASURY_ADDRESS() external view returns (address) {
    return address(this);
  }
}

contract VDebtM {
  function balanceOf(address) external pure returns (uint256) {
    return 1e18;
  }

  function scaledBalanceOf(address) external pure returns (uint256) {
    return 1e18;
  }

  function scaledTotalSupply() external pure returns (uint256) {
    return 1e18;
  }

  function getPreviousIndex(address) external pure returns (uint256) {
    return 0;
  }

  function burn(
    address,
    uint256,
    uint256
  ) external pure returns (uint256) {
    return 1e18;
  }
}

contract SDebtM {
  function balanceOf(address) external pure returns (uint256) {
    return 0;
  }

  function totalSupply() external pure returns (uint256) {
    return 0;
  }

  function getUserLastUpdated(address) external pure returns (uint40) {
    return 0;
  }

  function getSupplyData()
    external
    pure
    returns (
      uint256,
      uint256,
      uint256,
      uint40
    )
  {
    return (0, 0, 0, 0);
  }

  function burn(address, uint256) external pure returns (uint256, uint256) {
    return (0, 0);
  }
}

contract RateM {
  function calculateInterestRates(DataTypes.CalculateInterestRatesParams memory)
    external
    pure
    returns (
      uint256,
      uint256,
      uint256
    )
  {
    return (0, 0, 0);
  }
}

contract UnderlyingM {
  function transferFrom(
    address,
    address,
    uint256
  ) external pure returns (bool) {
    return true;
  }

  function balanceOf(address) external pure returns (uint256) {
    return 1e30;
  }
}

/// Proof that LiquidationLogic.executeLiquidationCall never adjusts
/// `isolationModeTotalDebt`, while BorrowLogic.executeRepay does. Repaying
/// isolated debt frees the debt ceiling; liquidating the identical debt does
/// not, so the ceiling is consumed permanently.
contract ProofIsolationDebtNotReleasedOnLiquidation {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;
  using UserConfiguration for DataTypes.UserConfigurationMap;

  mapping(address => DataTypes.ReserveData) internal reserves;
  mapping(address => DataTypes.UserConfigurationMap) internal usersConfig;
  mapping(uint256 => address) internal reservesList;
  mapping(uint8 => DataTypes.EModeCategory) internal eModeCategories;

  address internal collateralAsset;
  address internal debtAsset;
  address internal oracle;

  address constant VICTIM = address(0xBEEF);

  uint128 constant ISOLATION_DEBT_BEFORE = 50000; // 500.00, DEBT_CEILING_DECIMALS == 2
  uint256 constant RAY = 1e27;

  function _setup() internal {
    oracle = address(new OracleM());
    address aTok = address(new ATokenM());
    address vTok = address(new VDebtM());
    address sTok = address(new SDebtM());
    address rate = address(new RateM());
    collateralAsset = address(new UnderlyingM());
    debtAsset = address(new UnderlyingM());

    // --- isolated collateral reserve, id 0 ---
    DataTypes.ReserveConfigurationMap memory cCfg;
    cCfg.setDecimals(18);
    cCfg.setActive(true);
    cCfg.setLtv(5000);
    cCfg.setLiquidationThreshold(6000);
    cCfg.setLiquidationBonus(10500);
    cCfg.setDebtCeiling(1000000); // isolation mode ON for this asset
    reserves[collateralAsset].configuration = cCfg;
    reserves[collateralAsset].id = 0;
    reserves[collateralAsset].liquidityIndex = uint128(RAY);
    reserves[collateralAsset].variableBorrowIndex = uint128(RAY);
    reserves[collateralAsset].lastUpdateTimestamp = uint40(block.timestamp);
    reserves[collateralAsset].aTokenAddress = aTok;
    reserves[collateralAsset].variableDebtTokenAddress = vTok;
    reserves[collateralAsset].stableDebtTokenAddress = sTok;
    reserves[collateralAsset].interestRateStrategyAddress = rate;
    reserves[collateralAsset].isolationModeTotalDebt = ISOLATION_DEBT_BEFORE;
    reservesList[0] = collateralAsset;

    // --- borrowed reserve, id 1 ---
    DataTypes.ReserveConfigurationMap memory dCfg;
    dCfg.setDecimals(18);
    dCfg.setActive(true);
    reserves[debtAsset].configuration = dCfg;
    reserves[debtAsset].id = 1;
    reserves[debtAsset].liquidityIndex = uint128(RAY);
    reserves[debtAsset].variableBorrowIndex = uint128(RAY);
    reserves[debtAsset].lastUpdateTimestamp = uint40(block.timestamp);
    reserves[debtAsset].aTokenAddress = aTok;
    reserves[debtAsset].variableDebtTokenAddress = vTok;
    reserves[debtAsset].stableDebtTokenAddress = sTok;
    reserves[debtAsset].interestRateStrategyAddress = rate;
    reservesList[1] = debtAsset;

    // Victim: isolated collateral (id 0) + variable borrow (id 1).
    usersConfig[VICTIM].setUsingAsCollateral(0, true);
    usersConfig[VICTIM].setBorrowing(1, true);
  }

  function testLiquidationLeavesIsolationDebtWhileRepayClearsIt() external {
    _setup();

    // Victim really is in isolation mode against the isolated collateral.
    (bool iso, address isoAsset, ) = usersConfig[VICTIM].getIsolationModeState(
      reserves,
      reservesList
    );
    require(iso, 'victim not in isolation mode');
    require(isoAsset == collateralAsset, 'wrong isolation collateral');
    require(
      reserves[collateralAsset].isolationModeTotalDebt == ISOLATION_DEBT_BEFORE,
      'isolation debt not seeded'
    );

    // --- Path A: liquidate the position (health factor is 0.6e18) ---
    LiquidationLogic.executeLiquidationCall(
      reserves,
      usersConfig,
      reservesList,
      eModeCategories,
      DataTypes.ExecuteLiquidationCallParams({
        reservesCount: 2,
        debtToCover: 1e18,
        collateralAsset: collateralAsset,
        debtAsset: debtAsset,
        user: VICTIM,
        receiveAToken: false,
        priceOracle: oracle,
        userEModeCategory: 0,
        priceOracleSentinel: address(0)
      })
    );

    // The debt was burned, but the isolation ceiling was never credited back.
    require(
      reserves[collateralAsset].isolationModeTotalDebt == ISOLATION_DEBT_BEFORE,
      'liquidation DID adjust isolationModeTotalDebt - no finding'
    );

    // --- Path B: the same debt repaid normally, same state shape ---
    BorrowLogic.executeRepay(
      reserves,
      reservesList,
      reserves[debtAsset],
      usersConfig[VICTIM],
      DataTypes.ExecuteRepayParams({
        asset: debtAsset,
        amount: 1e18,
        rateMode: 2, // VARIABLE
        onBehalfOf: VICTIM,
        useATokens: false
      })
    );

    // Repay scales 1e18 of an 18-decimal asset down to 100 ceiling units and
    // subtracts it. Liquidation of the identical amount subtracted nothing.
    require(
      reserves[collateralAsset].isolationModeTotalDebt == ISOLATION_DEBT_BEFORE - 100,
      'repay did not release the isolation debt as expected'
    );
  }
}
