// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract Token {
    mapping(address => uint256) public balanceOf;

    function mint(address to, uint256 amount) external {
        balanceOf[to] += amount;
    }

    function transfer(address to, uint256 amount) external {
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
    }
}

contract Vault {
    Token public immutable token;
    uint256 public totalShares;
    mapping(address => uint256) public shares;

    constructor(Token token_) {
        token = token_;
    }

    /// Call after sending `amount` tokens to the vault.
    function deposit(uint256 amount) external {
        uint256 before = token.balanceOf(address(this)) - amount;
        uint256 minted = totalShares == 0 ? amount : amount * totalShares / before;
        shares[msg.sender] += minted;
        totalShares += minted;
    }

    function transferShares(address to, uint256 amount) external {
        shares[msg.sender] -= amount;
        shares[to] += amount;
    }

    function price() external view returns (uint256) {
        return 1e18 * token.balanceOf(address(this)) / totalShares;
    }
}

contract Lending {
    Token public immutable token;
    Vault public immutable vault;
    mapping(address => uint256) public debt;

    constructor(Token token_, Vault vault_) {
        token = token_;
        vault = vault_;
    }

    function rate() public view virtual returns (uint256) {
        return 1e36 / vault.price();
    }

    /// Call after sending `shares` vault shares to this contract.
    function borrow(uint256 shares, uint256 amount) external {
        uint256 needed = amount * rate() / 1e18;
        require(needed <= shares, "not enough collateral");
        debt[msg.sender] += amount;
        token.transfer(msg.sender, amount);
    }
}

contract LendingFixed is Lending {
    constructor(Token token_, Vault vault_) Lending(token_, vault_) {}

    function rate() public view override returns (uint256 r) {
        r = super.rate();
        require(r > 0, "bad price");
    }
}
