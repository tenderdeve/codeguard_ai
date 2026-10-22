// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import "forge-std/Test.sol";
import { PriceWatcher } from "src/protocol/PriceWatcher.sol";

contract MockRegistry {
    address public owner;
    mapping(string => address) public addrs;

    constructor(address _owner) {
        owner = _owner;
    }

    function setAddress(string memory k, address v) external {
        addrs[k] = v;
    }

    function getAddress(string memory k) external view returns (address) {
        return addrs[k];
    }
}

contract MockReusdOracle {
    uint256 public p = 0.99e18;

    function price() external view returns (uint256) {
        return p;
    }

    function priceAsCrvusd() external view returns (uint256) {
        return p;
    }

    function oraclePriceAsCrvusd() external view returns (uint256) {
        return p;
    }
}

/// Only `currentRateInfo()` is read by PriceWatcher.findPairPriceWeight.
contract MockPair {
    uint64 public last;

    function setLast(uint64 v) external {
        last = v;
    }

    function currentRateInfo() external view returns (uint64, uint64, uint128) {
        return (last, 0, 0);
    }
}

contract ProofPriceWatcherStaleTimestampDoS is Test {
    MockRegistry registry;
    MockReusdOracle oracle;
    PriceWatcher watcher;
    MockPair pair;

    function setUp() public {
        // A realistic-but-small chain time keeps the unbounded walk cheap to demonstrate.
        vm.warp(2_000_000);

        oracle = new MockReusdOracle();
        registry = new MockRegistry(address(0xC0FFEE));
        registry.setAddress("REUSD_ORACLE", address(oracle));

        watcher = new PriceWatcher(address(registry));
        pair = new MockPair();
    }

    /// The constructor writes a sentinel node at index 0 with timestamp 0, so
    /// `timeMap[0] == 0` — indistinguishable from "no node recorded". Index 1 is the
    /// first real node, written at the 6h bucket containing deployment time.
    function testOnlySentinelAndFirstRealNodeExist() public view {
        assertEq(watcher.priceDataLength(), 2);
        (uint64 ts0,,) = watcher.priceData(0);
        assertEq(ts0, 0, "sentinel node has timestamp 0 and maps to index 0");
    }

    /// A pair whose last interest-accrual timestamp predates the PriceWatcher's first
    /// real node has no bucket at or below its floored time. `findPairPriceWeight`
    /// then walks `ftime -= UPDATE_INTERVAL` forever — the comment claims this is
    /// "impossible to loop forever", but `timeMap[0]` is 0, so the walk runs past
    /// zero and reverts on arithmetic underflow.
    function testStalePairTimestampBricksPriceWeightLookup() public {
        pair.setLast(uint64(1_000_000)); // long before the watcher was deployed

        vm.expectRevert(stdError.arithmeticError);
        watcher.findPairPriceWeight(address(pair));
    }

    /// Same call succeeds for a pair whose timestamp is at/after the first real node,
    /// isolating the stale-timestamp case as the cause.
    function testCurrentPairTimestampWorks() public {
        pair.setLast(uint64(block.timestamp));
        uint256 w = watcher.findPairPriceWeight(address(pair));
        assertGt(w, 0, "weight is computed normally for an up-to-date pair");
    }

    /// Gaps in the middle are tolerated (the walk finds an older node), confirming the
    /// failure is specifically "no node exists below the pair's bucket", not any gap.
    function testGapAfterFirstNodeIsTolerated() public {
        // advance well past the first node without ever calling updatePriceData()
        vm.warp(block.timestamp + 10 days);
        pair.setLast(uint64(block.timestamp - 2 days));
        uint256 w = watcher.findPairPriceWeight(address(pair));
        assertGt(w, 0);
    }
}
