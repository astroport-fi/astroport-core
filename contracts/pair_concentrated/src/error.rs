use cosmwasm_std::{ConversionOverflowError, Decimal256, OverflowError, StdError, Uint128};
use thiserror::Error;

use cw_utils::{ParseReplyError, PaymentError};

use astroport::{asset::MINIMUM_LIQUIDITY_AMOUNT_PCL, pair::MAX_FEE_SHARE_BPS};
use astroport_circular_buffer::error::BufferError;
use astroport_pcl_common::error::PclError;

/// This enum describes pair contract errors
#[derive(Error, Debug, PartialEq)]
pub enum ContractError {
    #[error("{0}")]
    Std(#[from] StdError),

    #[error("The pool is exit-only: only withdrawing liquidity is allowed")]
    ExitOnly {},

    #[error("The pool already withholds {0}")]
    ExitOnlyAlreadySet(String),

    #[error("Received {received} {asset_name} but expected {expected}")]
    WithdrawSlippageViolation {
        asset_name: String,
        received: Uint128,
        expected: Uint128,
    },

    #[error("{0}")]
    ConversionOverflowError(#[from] ConversionOverflowError),

    #[error("{0}")]
    ParseReplyError(#[from] ParseReplyError),

    #[error("{0}")]
    OverflowError(#[from] OverflowError),

    #[error("{0}")]
    CircularBuffer(#[from] BufferError),

    #[error("{0}")]
    PaymentError(#[from] PaymentError),

    #[error("{0}")]
    PclError(#[from] PclError),

    #[error("Unauthorized")]
    Unauthorized {},

    #[error("CW20 tokens can be swapped via Cw20::Send message only")]
    Cw20DirectSwap {},

    #[error("You need to provide init params")]
    InitParamsNotFound {},

    #[error("Initial provide can not be one-sided")]
    InvalidZeroAmount {},

    #[error("Initial liquidity must be more than {}", MINIMUM_LIQUIDITY_AMOUNT_PCL)]
    MinimumLiquidityAmountError {},

    #[error("Failed to parse or process reply message")]
    FailedToParseReply {},

    #[error("Pair is not registered in the factory. Only swap and withdraw are allowed")]
    PairIsNotRegistered {},

    #[error("Invalid number of assets. This pair supports only {0} assets")]
    InvalidNumberOfAssets(usize),

    #[error("The asset {0} does not belong to the pair")]
    InvalidAsset(String),

    #[error("Contract can't be migrated!")]
    MigrationError {},

    #[error(
        "Fee share is 0 or exceeds maximum allowed value of {} bps",
        MAX_FEE_SHARE_BPS
    )]
    FeeShareOutOfBounds {},

    #[error("Slippage is more than expected: received {0}, expected {1} LP tokens")]
    ProvideSlippageViolation(Uint128, Uint128),

    #[error("Operation is not supported")]
    NotSupported {},

    #[error("Swap is too small: the offer must be at least {min_offer} and the return at least {min_return}")]
    SwapTooSmall {
        min_offer: Decimal256,
        min_return: Decimal256,
    },
}
