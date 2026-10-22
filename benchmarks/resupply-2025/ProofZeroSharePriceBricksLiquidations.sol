// SPDX-License-Identifier: MIT
pragma solidity 0.8.28;

import { Test, stdError } from "forge-std/Test.sol";
import { ResupplyPair } from "src/protocol/ResupplyPair.sol";
import { BasicVaultOracle } from "src/protocol/BasicVaultOracle.sol";
import { IERC4626 } from "src/interfaces/IERC4626.sol";

/*
  PROOF: BasicVaultOracle bounds the ERC4626 share price from ABOVE only
  (`require(_price < 1e22)`). A vault reporting a zero share price therefore
  passes validation, and ResupplyPairCore._updateExchangeRate then evaluates
      _exchangeRate = 1e36 / priceFromOracle
  which panics with 0x12 (division by zero).

  `liquidate()` calls _updateExchangeRate() unconditionally before it can check
  anything, so once the collateral vault reports zero the pair's liquidation path
  is permanently unreachable while the debt stays on the books. `repay()` never
  touches the exchange rate and still works, which is what makes this an
  availability failure on exactly the path that clears bad debt.

  Real code under test: real BasicVaultOracle, real ResupplyPair. The zero price
  is injected with vm.mockCall on convertToAssets -- the same technique the
  project's own test/e2e/protocol/PriceManipulation.t.sol uses.
*/

contract MiniERC20B {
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

contract MockVaultB is MiniERC20B {
    MiniERC20B public immutable underlying;

    constructor(MiniERC20B _u) MiniERC20B("Vault", "vUSD") {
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

contract MockCoreB {
    uint256 public immutable startTime;
    uint256 public constant epochLength = 1 weeks;

    constructor() {
        startTime = (block.timestamp / 1 weeks) * 1 weeks;
    }
}

contract MockRegistryB {
    address public token;
    address public rewardHandler;
    address public liquidationHandler;
    address public redemptionHandler;
    address public feeDeposit;

    constructor(address _token) {
        token = _token;
    }

    function setLiquidationHandler(address _h) external {
        liquidationHandler = _h;
    }

    function claimRewards(address) external {}

    function mint(address to, uint256 amount) external {
        MiniERC20B(token).mint(to, amount);
    }
}

contract MockRateCalculatorB {
    function getNewRate(address, uint256, uint256) external pure returns (uint64, uint128) {
        return (0, 1e18);
    }
}

contract ProofZeroSharePriceBricksLiquidations is Test {
    uint256 constant MAX_LTV = 85_000;
    uint256 constant BORROW_LIMIT = 10_000_000e18;

    MiniERC20B underlying;
    MiniERC20B stable;
    MiniERC20B gov;
    MockVaultB vault;
    BasicVaultOracle oracle;
    MockCoreB core;
    MockRegistryB registry;
    ResupplyPair pair;

    address borrower = address(0xB0B);
    address seeder = address(0x5EED);
    address liqHandler = address(0x1190);

    function setUp() public {
        underlying = new MiniERC20B("Underlying", "U");
        stable = new MiniERC20B("reUSD", "reUSD");
        gov = new MiniERC20B("Gov", "GOV");
        vault = new MockVaultB(underlying);
        oracle = new BasicVaultOracle("BasicVaultOracle");
        core = new MockCoreB();
        registry = new MockRegistryB(address(stable));
        registry.setLiquidationHandler(liqHandler);

        underlying.mint(seeder, 1_000e18);
        vm.startPrank(seeder);
        underlying.approve(address(vault), type(uint256).max);
        vault.deposit(1_000e18, seeder);
        vm.stopPrank();

        pair = new ResupplyPair(
            address(core),
            abi.encode(
                address(vault),
                address(oracle),
                address(new MockRateCalculatorB()),
                MAX_LTV,
                BORROW_LIMIT,
                uint256(5_000),
                uint256(0),
                uint256(0)
            ),
            abi.encode(address(registry)),
            abi.encode("proof-pair-b", address(gov), address(0), uint256(0))
        );
    }

    function testZeroSharePricePassesOracleThenBricksLiquidate() public {
        // --- A real position exists -------------------------------------
        underlying.mint(borrower, 10_000e18);
        vm.startPrank(borrower);
        underlying.approve(address(pair), type(uint256).max);
        pair.addCollateral(10_000e18, borrower);
        pair.borrow(5_000e18, 0, borrower);
        vm.stopPrank();

        assertEq(stable.balanceOf(borrower), 5_000e18, "position opened");
        assertEq(pair.updateExchangeRate(), 1e18, "healthy rate");

        // --- The collateral vault now reports a zero share price ---------
        // (assets lost while shares remain outstanding)
        vm.mockCall(
            address(vault),
            abi.encodeWithSelector(IERC4626.convertToAssets.selector),
            abi.encode(uint256(0))
        );

        // The oracle ACCEPTS it: the only bound is the upper one.
        assertEq(oracle.getPrices(address(vault)), 0, "zero price passes require(_price < 1e22)");

        // --- 1e36 / 0 panics, so the rate can never be refreshed --------
        vm.expectRevert(stdError.divisionError);
        pair.updateExchangeRate();

        // --- liquidate() updates the rate before anything else, so the
        //     liquidation path is unreachable for this borrower ----------
        vm.prank(liqHandler);
        vm.expectRevert(stdError.divisionError);
        pair.liquidate(borrower);

        // --- but the debt is still fully on the books -------------------
        uint256 debt = pair.toBorrowAmount(pair.userBorrowShares(borrower), true, false);
        assertEq(debt, 5_000e18, "debt still owed, with no way to liquidate it");

        // --- and repay() works, because it never touches the rate -------
        // (proves the brick is specific to the exchange-rate paths)
        uint256 sharesOwed = pair.userBorrowShares(borrower);
        vm.startPrank(borrower);
        stable.approve(address(pair), type(uint256).max);
        pair.repay(sharesOwed, borrower);
        vm.stopPrank();
        assertEq(pair.userBorrowShares(borrower), 0, "repay still functions");
    }
}
