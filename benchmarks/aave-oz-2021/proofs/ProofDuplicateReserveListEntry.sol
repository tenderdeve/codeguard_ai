// SPDX-License-Identifier: agpl-3.0
pragma solidity 0.8.7;

import {Pool} from '../../../contracts/protocol/pool/Pool.sol';
import {IPoolAddressesProvider} from '../../../contracts/interfaces/IPoolAddressesProvider.sol';

/// Stands in for the underlying asset and for the three reserve tokens.
/// dropReserve's validation requires zero total supply on all three.
contract DummyToken {
  function totalSupply() external pure returns (uint256) {
    return 0;
  }
}

/// Proof that Pool._addReserveToList has no `break` after placing an asset, so
/// when the reserve list contains a hole (left by dropReserve) the newly listed
/// asset is written into EVERY empty slot it scans - leaving the same asset at
/// more than one index in _reservesList.
///
/// The test contract doubles as the PoolAddressesProvider and the PoolConfigurator.
contract ProofDuplicateReserveListEntry {
  Pool internal pool;

  function getPoolConfigurator() external view returns (address) {
    return address(this);
  }

  function testNewReserveLandsInEveryEmptySlot() external {
    pool = new Pool();
    pool.initialize(IPoolAddressesProvider(address(this)));

    address assetA = address(new DummyToken());
    address assetB = address(new DummyToken());
    address assetC = address(new DummyToken());
    address tok = address(new DummyToken());
    address strategy = address(new DummyToken());

    // Two reserves: A at index 0, B at index 1.
    pool.initReserve(assetA, tok, tok, tok, strategy);
    pool.initReserve(assetB, tok, tok, tok, strategy);
    require(pool.getReserveData(assetA).id == 0, 'A not at index 0');
    require(pool.getReserveData(assetB).id == 1, 'B not at index 1');

    // Governance drops A, punching a hole at index 0 while _reservesCount stays 2.
    pool.dropReserve(assetA);

    // Listing C now scans i = 0..2 and writes into every empty slot it finds,
    // because the loop never breaks: slot 0 (the hole) AND slot 2.
    pool.initReserve(assetC, tok, tok, tok, strategy);

    address[] memory list = pool.getReservesList();

    // C's own id is the LAST slot written, not the hole it first filled.
    require(pool.getReserveData(assetC).id == 2, 'C id is not the last written slot');

    uint256 occurrences = 0;
    for (uint256 i = 0; i < list.length; i++) {
      if (list[i] == assetC) occurrences++;
    }

    // The same asset is now reachable at two different reserve indices.
    require(occurrences == 2, 'asset C is not duplicated in the reserve list');
    require(list.length == 3, 'unexpected reserve list length');
    require(list[0] == assetC, 'hole at index 0 not filled with C');
    require(list[2] == assetC, 'slot 2 not also filled with C');

    // GenericLogic.calculateUserAccountData walks indices 0.._reservesCount and
    // resolves each through _reservesList, so any user still carrying the stale
    // collateral/borrow bit from dropped reserve A now has their asset C balance
    // counted a second time under index 0, on top of index 2.
  }
}
