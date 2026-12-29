// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

interface IERC20 {
    function transfer(address to, uint256 amount) external returns (bool);
    function transferFrom(address from, address to, uint256 amount) external returns (bool);
    function balanceOf(address who) external view returns (uint256);
}

contract ToyVault {
    IERC20 public immutable asset;
    address public owner;
    uint256 public feeBps;
    uint256 public totalShares;
    mapping(address => uint256) public shares;
    mapping(address => uint256) public ethCredit;

    constructor(IERC20 _asset) {
        asset = _asset;
        owner = msg.sender;
        feeBps = 50;
    }

    function setFee(uint256 newFeeBps) external {
        feeBps = newFeeBps;
    }

    function totalAssets() public view returns (uint256) {
        return asset.balanceOf(address(this));
    }

    function deposit(uint256 amount) external returns (uint256 minted) {
        uint256 supply = totalShares;
        minted = supply == 0 ? amount : (amount * supply) / totalAssets();
        asset.transferFrom(msg.sender, address(this), amount);
        shares[msg.sender] += minted;
        totalShares = supply + minted;
    }

    function withdraw(uint256 shareAmount) external returns (uint256 out) {
        out = (shareAmount * totalAssets()) / totalShares;
        uint256 fee = (out * feeBps) / 10_000;
        shares[msg.sender] -= shareAmount;
        totalShares -= shareAmount;
        asset.transfer(msg.sender, out - fee);
        asset.transfer(owner, fee);
    }

    function depositEth() external payable {
        ethCredit[msg.sender] += msg.value;
    }

    function withdrawEth() external {
        uint256 amount = ethCredit[msg.sender];
        (bool ok, ) = msg.sender.call{value: amount}("");
        require(ok, "send failed");
        ethCredit[msg.sender] = 0;
    }
}
