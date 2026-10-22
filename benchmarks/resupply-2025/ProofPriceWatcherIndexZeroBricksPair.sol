// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import { Test, stdError } from "forge-std/Test.sol";
import { PriceWatcher } from "src/protocol/PriceWatcher.sol";
import { ResupplyPair } from "src/protocol/ResupplyPair.sol";
import { BasicVaultOracle } from "src/protocol/BasicVaultOracle.sol";
import { IPriceWatcher } from "src/interfaces/IPriceWatcher.sol";

/*
  PROOF: PriceWatcher.timeMap uses 0 as its "not found" sentinel, but 0 is also a
  VALID priceData index -- the constructor pushes the genesis node at index 0 and
  writes `timeMap[_getTimestampFloor(0)] = 0`. So the genesis node is permanently
  unreachable by lookup, and findPairPriceWeight's recovery loop

      while(currentIndex == 0){ ftime -= UPDATE_INTERVAL; currentIndex = timeMap[ftime]; }

  cannot terminate for any lastPairUpdate that precedes the first real node. It
  walks ftime down past 0 and panics 0x11 (underflow). The inline comment
  "impossible to loop forever" is true only because it underflows instead.

  Why that matters: InterestRateCalculatorV2._getNewRate calls
      uint256 priceweight = IPriceWatcher(priceWatcher).findPairPriceWeight(_pair);
  with NO try/catch, and that sits under ResupplyPairCore._addInterest(), which
  fronts every pair entry point -- borrow, repay, addCollateral, removeCollateral,
  liquidate, redeemCollateral. A reverting findPairPriceWeight therefore bricks the
  whole pair, including the two paths that clear debt.

  Test 1 exercises the REAL PriceWatcher and proves the revert plus the unreachable
  genesis node.
  Test 2 wires a REAL ResupplyPair to a rate calculator that makes the same single
  call InterestRateCalculatorV2 makes, and shows repay/liquidate/addInterest all
  revert. That calculator is a stand-in (V2 itself reads a hardcoded mainnet sfrxUSD
  address and cannot run locally); it reproduces V2's call shape, nothing more.
*/

contract MiniERC20C {
    string public name;
    string public symbol;
    uint8 public constant decimals = 18;
    uint256 public totalSupply;
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;

    constructor(string memory _n, string memory _s) {
        name = _n;
        symbol = _s;
    }

    function mint(address to, uint256 amt) public {
        balanceOf[to] += amt;
        totalSupply += amt;
    }

    function burn(address from, uint256 amt) public {
        balanceOf[from] -= amt;
        totalSupply -= amt;
    }

    function approve(address s, uint256 a) external returns (bool) {
        allowance[msg.sender][s] = a;
        return true;
    }

    function transfer(address to, uint256 a) external returns (bool) {
        balanceOf[msg.sender] -= a;
        balanceOf[to] += a;
        return true;
    }

    function transferFrom(address f, address t, uint256 a) external returns (bool) {
        if (f != msg.sender) {
            uint256 al = allowance[f][msg.sender];
            if (al != type(uint256).max) allowance[f][msg.sender] = al - a;
        }
        balanceOf[f] -= a;
        balanceOf[t] += a;
        return true;
    }
}

contract MockVaultC is MiniERC20C {
    MiniERC20C public immutable underlying;

    constructor(MiniERC20C _u) MiniERC20C("Vault", "vUSD") {
        underlying = _u;
    }

    function asset() external view returns (address) {
        return address(underlying);
    }

    function totalAssets() public view returns (uint256) {
        return underlying.balanceOf(address(this));
    }

    function convertToAssets(uint256 shares) public view returns (uint256) {
        uint256 ts = totalSupply;
        return ts == 0 ? shares : (shares * totalAssets()) / ts;
    }

    function convertToShares(uint256 assets) public view returns (uint256) {
        uint256 ta = totalAssets();
        return ta == 0 ? assets : (assets * totalSupply) / ta;
    }

    function deposit(uint256 assets, address receiver) external returns (uint256 shares) {
        shares = convertToShares(assets);
        underlying.transferFrom(msg.sender, address(this), assets);
        mint(receiver, shares);
    }

    function redeem(uint256 shares, address receiver, address owner) external returns (uint256 assets) {
        assets = convertToAssets(shares);
        burn(owner, shares);
        underlying.transfer(receiver, assets);
    }
}

contract MockReusdOracle {
    function price() external pure returns (uint256) {
        return 1e18;
    }

    function priceAsCrvusd() external pure returns (uint256) {
        return 0.99e18; // off peg, so weight is non-zero
    }
}

contract MockCoreC {
    uint256 public immutable startTime;
    uint256 public constant epochLength = 1 weeks;

    constructor() {
        startTime = (block.timestamp / 1 weeks) * 1 weeks;
    }
}

contract MockRegistryC {
    address public token;
    address public rewardHandler;
    address public liquidationHandler;
    address public redemptionHandler;
    address public feeDeposit;
    address public owner;
    address public reusdOracle;

    constructor(address _token, address _owner, address _reusdOracle) {
        token = _token;
        owner = _owner;
        reusdOracle = _reusdOracle;
    }

    function setLiquidationHandler(address _h) external {
        liquidationHandler = _h;
    }

    function getAddress(string memory) external view returns (address) {
        return reusdOracle;
    }

    function claimRewards(address) external {}

    function mint(address to, uint256 amount) external {
        MiniERC20C(token).mint(to, amount);
    }
}

/// A pair stub that reports only what findPairPriceWeight reads.
contract PairStub {
    uint64 public lastTimestamp;

    constructor(uint64 _lastTimestamp) {
        lastTimestamp = _lastTimestamp;
    }

    function currentRateInfo() external view returns (uint64, uint64, uint128) {
        return (lastTimestamp, 0, 1e18);
    }
}

/// Reproduces the single PriceWatcher call that InterestRateCalculatorV2._getNewRate
/// makes, with no try/catch -- nothing else about V2 is modelled.
contract RateCalcMirroringV2 {
    address public priceWatcher;

    function setWatcher(address _w) external {
        priceWatcher = _w;
    }

    function getNewRate(address, uint256, uint256) external view returns (uint64, uint128) {
        if (priceWatcher != address(0)) {
            IPriceWatcher(priceWatcher).findPairPriceWeight(msg.sender);
        }
        return (0, 1e18);
    }
}

contract ProofPriceWatcherIndexZeroBricksPair is Test {
    MiniERC20C underlying;
    MiniERC20C stable;
    MiniERC20C gov;
    MockVaultC vault;
    BasicVaultOracle oracle;
    MockCoreC core;
    MockRegistryC registry;
    MockReusdOracle reusdOracle;
    ResupplyPair pair;
    RateCalcMirroringV2 rateCalc;

    address borrower = address(0xB0B);
    address seeder = address(0x5EED);
    address liqHandler = address(0x1190);

    // Small absolute timestamps keep the recovery loop short enough to observe.
    uint256 constant PAIR_DEPLOY_TS = 7 days; // 604800, an exact 6h multiple
    uint256 constant WATCHER_DEPLOY_TS = 30 days; // 2592000, an exact 6h multiple

    function setUp() public {
        vm.warp(PAIR_DEPLOY_TS);

        underlying = new MiniERC20C("Underlying", "U");
        stable = new MiniERC20C("reUSD", "reUSD");
        gov = new MiniERC20C("Gov", "GOV");
        vault = new MockVaultC(underlying);
        oracle = new BasicVaultOracle("BasicVaultOracle");
        core = new MockCoreC();
        reusdOracle = new MockReusdOracle();
        registry = new MockRegistryC(address(stable), address(this), address(reusdOracle));
        registry.setLiquidationHandler(liqHandler);
        rateCalc = new RateCalcMirroringV2();

        underlying.mint(seeder, 1_000e18);
        vm.startPrank(seeder);
        underlying.approve(address(vault), type(uint256).max);
        vault.deposit(1_000e18, seeder);
        vm.stopPrank();

        // Pair is deployed now, so its currentRateInfo.lastTimestamp == PAIR_DEPLOY_TS.
        pair = new ResupplyPair(
            address(core),
            abi.encode(
                address(vault),
                address(oracle),
                address(rateCalc),
                uint256(85_000),
                uint256(10_000_000e18),
                uint256(5_000),
                uint256(0),
                uint256(0)
            ),
            abi.encode(address(registry)),
            abi.encode("proof-pair-c", address(gov), address(0), uint256(0))
        );

        // Open a real position while the watcher is not yet wired in.
        underlying.mint(borrower, 10_000e18);
        vm.startPrank(borrower);
        underlying.approve(address(pair), type(uint256).max);
        pair.addCollateral(10_000e18, borrower);
        pair.borrow(5_000e18, 0, borrower);
        vm.stopPrank();
    }

    function testIndexZeroIsUnreachableAndFindPairPriceWeightUnderflows() public {
        // PriceWatcher is deployed LATER than the pair's last rate update.
        vm.warp(WATCHER_DEPLOY_TS);
        PriceWatcher watcher = new PriceWatcher(address(registry));

        // Two nodes exist: genesis at index 0 (timestamp 0) and the real one at index 1.
        assertEq(watcher.priceDataLength(), 2, "genesis + first real node");
        (uint64 ts0,,) = watcher.priceData(0);
        assertEq(ts0, 0, "genesis node sits at timestamp 0");

        // The genesis node is UNREACHABLE: its timeMap slot holds 0, which is the
        // same value the mapping returns for an unwritten bucket.
        assertEq(watcher.timeMap(0), 0, "index 0 is indistinguishable from 'not found'");
        assertEq(watcher.timeMap(WATCHER_DEPLOY_TS), 1, "only the real node is findable");

        // A pair whose last rate update predates the watcher resolves to no bucket,
        // so the recovery loop walks ftime below zero and panics.
        PairStub stale = new PairStub(uint64(PAIR_DEPLOY_TS));
        vm.expectRevert(stdError.arithmeticError);
        watcher.findPairPriceWeight(address(stale));

        // Sanity: a pair updated at/after the watcher's own bucket resolves fine.
        PairStub fresh = new PairStub(uint64(WATCHER_DEPLOY_TS));
        uint256 w = watcher.findPairPriceWeight(address(fresh));
        assertEq(w, 1e16 / 1e10, "0.99 peg -> weight 1e6 scaled");
    }

    function testRevertingPriceWeightBricksEveryPairEntryPoint() public {
        vm.warp(WATCHER_DEPLOY_TS);
        PriceWatcher watcher = new PriceWatcher(address(registry));
        rateCalc.setWatcher(address(watcher));

        // Advance one second so _calculateInterest actually runs.
        vm.warp(WATCHER_DEPLOY_TS + 1);

        // The pair's lastTimestamp is still PAIR_DEPLOY_TS, which predates the
        // watcher -- so every entry point that calls _addInterest() now reverts.
        vm.expectRevert(stdError.arithmeticError);
        pair.addInterest(false);

        uint256 sharesOwed = pair.userBorrowShares(borrower);

        vm.startPrank(borrower);
        stable.approve(address(pair), type(uint256).max);
        vm.expectRevert(stdError.arithmeticError);
        pair.repay(sharesOwed, borrower);
        vm.stopPrank();

        vm.prank(liqHandler);
        vm.expectRevert(stdError.arithmeticError);
        pair.liquidate(borrower);

        vm.startPrank(borrower);
        vm.expectRevert(stdError.arithmeticError);
        pair.removeCollateral(1e18, borrower);
        vm.stopPrank();

        // Debt and collateral are both stranded: no way to repay, liquidate or exit.
        assertEq(sharesOwed, 5_000e18, "debt stranded on a bricked pair");
    }
}
