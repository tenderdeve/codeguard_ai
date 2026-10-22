// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {SupplyLogic} from '../../../contracts/protocol/libraries/logic/SupplyLogic.sol';
import {DataTypes} from '../../../contracts/protocol/libraries/types/DataTypes.sol';
import {ReserveConfiguration} from '../../../contracts/protocol/libraries/configuration/ReserveConfiguration.sol';
import {UserConfiguration} from '../../../contracts/protocol/libraries/configuration/UserConfiguration.sol';

/// An underlying that withholds 1% on every transfer, as many real tokens do.
contract FeeOnTransferToken {
  mapping(address => uint256) public balanceOf;
  uint256 public constant FEE_BPS = 100; // 1%

  function transferFrom(
    address,
    address to,
    uint256 amount
  ) external returns (bool) {
    uint256 fee = (amount * FEE_BPS) / 10000;
    balanceOf[to] += amount - fee; // the aToken receives strictly less
    return true;
  }
}

/// Records what the pool asked it to mint.
contract RecordingAToken {
  uint256 public lastMintAmount;

  function mint(
    address,
    uint256 amount,
    uint256
  ) external returns (bool) {
    lastMintAmount = amount;
    return true;
  }

  function scaledTotalSupply() external pure returns (uint256) {
    return 0;
  }

  function totalSupply() external pure returns (uint256) {
    return 0;
  }
}

contract VDebtS {
  function scaledTotalSupply() external pure returns (uint256) {
    return 0;
  }
}

contract SDebtS {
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
}

contract RateS {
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

/// Proof that SupplyLogic.executeSupply transfers `params.amount` and then mints
/// `params.amount` of aTokens without ever measuring what the aToken actually
/// received. With a fee-on-transfer underlying the two diverge, so aTokens are
/// issued against collateral that never arrived.
contract ProofSupplyMintsRequestedNotReceived {
  using ReserveConfiguration for DataTypes.ReserveConfigurationMap;
  using UserConfiguration for DataTypes.UserConfigurationMap;

  mapping(address => DataTypes.ReserveData) internal reserves;
  mapping(uint256 => address) internal reservesList;
  DataTypes.UserConfigurationMap internal userConfig;

  uint256 constant RAY = 1e27;
  uint256 constant SUPPLIED = 100e18;
  address constant SUPPLIER = address(0xBEEF);

  function testSupplyMintsRequestedAmountNotReceivedAmount() external {
    FeeOnTransferToken asset = new FeeOnTransferToken();
    RecordingAToken aToken = new RecordingAToken();
    address vTok = address(new VDebtS());
    address sTok = address(new SDebtS());
    address rate = address(new RateS());

    DataTypes.ReserveConfigurationMap memory cfg;
    cfg.setDecimals(18);
    cfg.setActive(true);
    // supplyCap 0 == uncapped, so validateSupply's cap branch short-circuits.

    reserves[address(asset)].configuration = cfg;
    reserves[address(asset)].id = 0;
    reserves[address(asset)].liquidityIndex = uint128(RAY);
    reserves[address(asset)].variableBorrowIndex = uint128(RAY);
    reserves[address(asset)].lastUpdateTimestamp = uint40(block.timestamp);
    reserves[address(asset)].aTokenAddress = address(aToken);
    reserves[address(asset)].variableDebtTokenAddress = vTok;
    reserves[address(asset)].stableDebtTokenAddress = sTok;
    reserves[address(asset)].interestRateStrategyAddress = rate;
    reservesList[0] = address(asset);

    require(asset.balanceOf(address(aToken)) == 0, 'aToken pre-funded');

    SupplyLogic.executeSupply(
      reserves,
      reservesList,
      userConfig,
      DataTypes.ExecuteSupplyParams({
        asset: address(asset),
        amount: SUPPLIED,
        onBehalfOf: SUPPLIER,
        referralCode: 0
      })
    );

    uint256 actuallyReceived = asset.balanceOf(address(aToken));
    uint256 minted = aToken.lastMintAmount();

    // The aToken took in 99, because the token withheld 1%.
    require(actuallyReceived == 99e18, 'fee-on-transfer did not apply');

    // But the pool minted claims on the full 100.
    require(minted == SUPPLIED, 'mint amount was not the requested amount');
    require(minted > actuallyReceived, 'no divergence - mint tracked receipts');

    // 1e18 of aTokens now exist with nothing behind them. The shortfall is
    // socialised across every supplier of this reserve: the last withdrawers
    // cannot be made whole.
    require(minted - actuallyReceived == 1e18, 'unexpected unbacked amount');
  }
}
