#![cfg(not(tarpaulin_include))]
#![allow(clippy::result_large_err)]

use astroport::asset::{native_asset_info, Asset, AssetInfo};
use astroport::factory::{Config as FactoryConfig, PairConfig, PairType};
use astroport::pair::{
    ConfigResponse, Cw20HookMsg, ExecuteMsg, FeeShareConfig, PoolResponse, QueryMsg,
};
use astroport_test::coins::TestCoin;
use astroport_test::cw_multi_test::Executor;
use cosmwasm_std::testing::{mock_dependencies, mock_env};
use cosmwasm_std::{coin, from_json, to_json_binary, Addr, Decimal, Empty, Uint128};
use cw20::Cw20ExecuteMsg;

use astroport_pair_lsd::contract::migrate;
use astroport_pair_lsd::error::ContractError;
use astroport_pair_lsd::msg::LsdPoolUpdateParams;

use crate::helper::{AppExtension, Helper, RateSource, Setup, ERIS_HUB};

mod helper;

const UNIT: u128 = 1_000_000;
const DAY: u64 = 86400;

fn luna() -> TestCoin {
    TestCoin::native("uluna")
}

fn amp() -> TestCoin {
    TestCoin::cw20("ampLUNA")
}

fn owner() -> Addr {
    Addr::unchecked("owner")
}

fn pool(fee_bps: u16, registered: bool) -> Helper {
    let mut helper = Helper::new(
        &owner(),
        Setup {
            test_coins: vec![luna(), amp()],
            amp: 100,
            fee_bps,
            rates: vec![RateSource::new(&amp(), ERIS_HUB, "2.5")],
            registered,
        },
    )
    .unwrap();
    let assets = [
        helper.asset(&luna(), 2_500_000 * UNIT),
        helper.asset(&amp(), 1_000_000 * UNIT),
    ];
    helper.provide_liquidity(&owner(), &assets, None).unwrap();
    helper
}

fn contract_err(err: anyhow::Error) -> ContractError {
    err.downcast().unwrap()
}

fn update(
    helper: &mut Helper,
    sender: &Addr,
    params: LsdPoolUpdateParams,
) -> Result<(), ContractError> {
    helper
        .update_config(sender, &params)
        .map(|_| ())
        .map_err(contract_err)
}

fn swap_luna(
    helper: &mut Helper,
    user: &Addr,
    amount: u128,
    belief_price: Option<Decimal>,
    max_spread: Option<Decimal>,
) -> Result<u128, ContractError> {
    let offer = helper.asset(&luna(), amount);
    helper.give_me_money(&[offer.clone()], user);
    let before = helper.coin_balance(&amp(), user);
    helper
        .app
        .execute_contract(
            user.clone(),
            helper.pair_addr.clone(),
            &ExecuteMsg::Swap {
                offer_asset: offer,
                ask_asset_info: None,
                belief_price,
                max_spread,
                to: None,
            },
            &[coin(amount, "uluna")],
        )
        .map_err(contract_err)?;
    Ok(helper.coin_balance(&amp(), user) - before)
}

fn pair_config(helper: &Helper) -> ConfigResponse {
    helper
        .app
        .wrap()
        .query_wasm_smart(&helper.pair_addr, &QueryMsg::Config {})
        .unwrap()
}

fn now(helper: &Helper) -> u64 {
    helper.app.block_info().time.seconds()
}

fn close(actual: u128, expected: u128, tolerance_bps: u128) -> bool {
    actual.abs_diff(expected) * 10000 <= expected * tolerance_bps
}

#[test]
fn ownership_moves_only_through_a_claimed_proposal() {
    let mut helper = pool(5, false);
    let pair = helper.pair_addr.clone();
    let new_owner = Addr::unchecked("new_owner");
    let stranger = Addr::unchecked("stranger");
    let propose = ExecuteMsg::ProposeNewOwner {
        owner: new_owner.to_string(),
        expires_in: DAY,
    };

    assert_eq!(pair_config(&helper).owner, owner());

    let err = helper
        .app
        .execute_contract(stranger.clone(), pair.clone(), &propose, &[])
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("Unauthorized"));

    let err = helper
        .app
        .execute_contract(
            new_owner.clone(),
            pair.clone(),
            &ExecuteMsg::ClaimOwnership {},
            &[],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("not found"));

    helper
        .app
        .execute_contract(owner(), pair.clone(), &propose, &[])
        .unwrap();

    let err = helper
        .app
        .execute_contract(
            stranger.clone(),
            pair.clone(),
            &ExecuteMsg::DropOwnershipProposal {},
            &[],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("Unauthorized"));

    helper
        .app
        .execute_contract(
            owner(),
            pair.clone(),
            &ExecuteMsg::DropOwnershipProposal {},
            &[],
        )
        .unwrap();
    let err = helper
        .app
        .execute_contract(
            new_owner.clone(),
            pair.clone(),
            &ExecuteMsg::ClaimOwnership {},
            &[],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("not found"));

    helper
        .app
        .execute_contract(owner(), pair.clone(), &propose, &[])
        .unwrap();
    helper.app.next_block(DAY + 1);
    let err = helper
        .app
        .execute_contract(
            new_owner.clone(),
            pair.clone(),
            &ExecuteMsg::ClaimOwnership {},
            &[],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("expired"));
    assert_eq!(pair_config(&helper).owner, owner());

    helper
        .app
        .execute_contract(owner(), pair.clone(), &propose, &[])
        .unwrap();
    let err = helper
        .app
        .execute_contract(
            stranger.clone(),
            pair.clone(),
            &ExecuteMsg::ClaimOwnership {},
            &[],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("Unauthorized"));

    helper
        .app
        .execute_contract(
            new_owner.clone(),
            pair.clone(),
            &ExecuteMsg::ClaimOwnership {},
            &[],
        )
        .unwrap();
    assert_eq!(pair_config(&helper).owner, new_owner);

    assert_eq!(
        update(
            &mut helper,
            &owner(),
            LsdPoolUpdateParams::UpdateFee { fee_bps: 10 }
        ),
        Err(ContractError::Unauthorized {})
    );
    update(
        &mut helper,
        &new_owner,
        LsdPoolUpdateParams::UpdateFee { fee_bps: 10 },
    )
    .unwrap();
    assert_eq!(helper.query_config().fee_bps, 10);
}

#[test]
fn fee_share_takes_its_cut_from_the_commission() {
    let mut helper = pool(30, true);
    let sharer = Addr::unchecked("sharer");
    let user = Addr::unchecked("user");
    let enable = |bps: u16| LsdPoolUpdateParams::EnableFeeShare {
        fee_share_bps: bps,
        fee_share_address: "sharer".to_string(),
    };

    assert_eq!(
        update(&mut helper, &owner(), enable(0)),
        Err(ContractError::FeeShareOutOfBounds {})
    );
    assert_eq!(
        update(&mut helper, &owner(), enable(1001)),
        Err(ContractError::FeeShareOutOfBounds {})
    );
    assert_eq!(
        update(&mut helper, &user, enable(1000)),
        Err(ContractError::Unauthorized {})
    );
    assert_eq!(helper.query_config().fee_share, None);

    update(&mut helper, &owner(), enable(1000)).unwrap();
    assert_eq!(
        helper.query_config().fee_share,
        Some(FeeShareConfig {
            bps: 1000,
            recipient: sharer.clone(),
        })
    );

    let offer = helper.asset(&luna(), 100_000 * UNIT);
    let simulated = helper.simulate_swap(&offer, None).unwrap();
    let commission = simulated.commission_amount.u128();
    assert!(close(commission, 40_000 * UNIT * 30 / 10000, 50));

    let pair = helper.pair_addr.clone();
    let maker = helper.maker.clone();
    let pool_before = helper.coin_balance(&amp(), &pair);
    let received = swap_luna(&mut helper, &user, 100_000 * UNIT, None, None).unwrap();
    assert_eq!(received, simulated.return_amount.u128());

    let shared = helper.coin_balance(&amp(), &sharer);
    let to_maker = helper.coin_balance(&amp(), &maker);
    assert_eq!(shared, commission / 10);
    assert_eq!(to_maker, (commission - shared) / 2);
    assert_eq!(
        pool_before - helper.coin_balance(&amp(), &pair),
        received + shared + to_maker
    );

    assert_eq!(
        update(&mut helper, &user, LsdPoolUpdateParams::DisableFeeShare),
        Err(ContractError::Unauthorized {})
    );
    update(&mut helper, &owner(), LsdPoolUpdateParams::DisableFeeShare).unwrap();
    assert_eq!(helper.query_config().fee_share, None);

    let simulated = helper.simulate_swap(&offer, None).unwrap();
    swap_luna(&mut helper, &user, 100_000 * UNIT, None, None).unwrap();
    assert_eq!(helper.coin_balance(&amp(), &sharer), shared);
    assert_eq!(
        helper.coin_balance(&amp(), &maker) - to_maker,
        simulated.commission_amount.u128() / 2
    );
}

#[test]
fn amp_ramps_linearly_within_its_limits() {
    let mut helper = pool(5, false);
    let start = |next_amp: u64, next_amp_time: u64| LsdPoolUpdateParams::StartChangingAmp {
        next_amp,
        next_amp_time,
    };
    let amp_now = |helper: &Helper| helper.query_config().amp;
    assert_eq!(amp_now(&helper), Decimal::from_ratio(100u8, 1u8));
    let d_before = helper.query_d().unwrap().u128();

    let t = now(&helper);
    assert_eq!(
        update(
            &mut helper,
            &Addr::unchecked("stranger"),
            start(200, t + DAY)
        ),
        Err(ContractError::Unauthorized {})
    );
    assert_eq!(
        update(&mut helper, &owner(), start(0, t + DAY)),
        Err(ContractError::IncorrectAmp {})
    );
    assert_eq!(
        update(&mut helper, &owner(), start(1_000_001, t + DAY)),
        Err(ContractError::IncorrectAmp {})
    );
    assert_eq!(
        update(&mut helper, &owner(), start(200, t + DAY)),
        Err(ContractError::MinAmpChangingTimeAssertion {})
    );

    helper.app.next_block(DAY);
    let t = now(&helper);
    assert_eq!(
        update(&mut helper, &owner(), start(1001, t + DAY)),
        Err(ContractError::MaxAmpChangeAssertion {})
    );
    assert_eq!(
        update(&mut helper, &owner(), start(9, t + DAY)),
        Err(ContractError::MaxAmpChangeAssertion {})
    );
    assert_eq!(
        update(&mut helper, &owner(), start(200, t + DAY - 1)),
        Err(ContractError::MinAmpChangingTimeAssertion {})
    );
    assert_eq!(amp_now(&helper), Decimal::from_ratio(100u8, 1u8));

    update(&mut helper, &owner(), start(200, t + 2 * DAY)).unwrap();
    assert_eq!(amp_now(&helper), Decimal::from_ratio(100u8, 1u8));
    helper.app.next_block(DAY);
    assert_eq!(amp_now(&helper), Decimal::from_ratio(150u8, 1u8));
    helper.app.next_block(DAY);
    assert_eq!(amp_now(&helper), Decimal::from_ratio(200u8, 1u8));
    helper.app.next_block(DAY);
    assert_eq!(amp_now(&helper), Decimal::from_ratio(200u8, 1u8));

    assert!(helper.query_d().unwrap().u128().abs_diff(d_before) <= 2);

    let t = now(&helper);
    update(&mut helper, &owner(), start(100, t + 2 * DAY)).unwrap();
    helper.app.next_block(DAY / 2);
    assert_eq!(amp_now(&helper), Decimal::from_ratio(175u8, 1u8));

    assert_eq!(
        update(
            &mut helper,
            &Addr::unchecked("stranger"),
            LsdPoolUpdateParams::StopChangingAmp {}
        ),
        Err(ContractError::Unauthorized {})
    );
    update(
        &mut helper,
        &owner(),
        LsdPoolUpdateParams::StopChangingAmp {},
    )
    .unwrap();
    helper.app.next_block(DAY / 2);
    assert_eq!(amp_now(&helper), Decimal::from_ratio(175u8, 1u8));

    let t = now(&helper);
    assert_eq!(
        update(&mut helper, &owner(), start(200, t + DAY)),
        Err(ContractError::MinAmpChangingTimeAssertion {})
    );
}

#[test]
fn share_queries_match_what_a_withdrawal_pays() {
    let mut helper = pool(5, false);
    let pair = helper.pair_addr.clone();
    let lp_token = helper.lp_token.clone();

    let pool_response: PoolResponse = helper
        .app
        .wrap()
        .query_wasm_smart(&pair, &QueryMsg::Pool {})
        .unwrap();
    assert_eq!(
        pool_response.assets,
        vec![
            helper.asset(&luna(), 2_500_000 * UNIT),
            helper.asset(&amp(), 1_000_000 * UNIT)
        ]
    );
    let owner_lp = helper.native_balance(&lp_token, &owner());
    assert_eq!(pool_response.total_share.u128(), owner_lp + 1000);
    assert!(close(helper.query_d().unwrap().u128(), 5_000_000 * UNIT, 1));

    let burn = owner_lp / 4;
    let total = pool_response.total_share.u128();
    let expected = vec![
        helper.asset(&luna(), 2_500_000 * UNIT * burn / total),
        helper.asset(&amp(), 1_000_000 * UNIT * burn / total),
    ];
    let share: Vec<Asset> = helper
        .app
        .wrap()
        .query_wasm_smart(
            &pair,
            &QueryMsg::Share {
                amount: burn.into(),
            },
        )
        .unwrap();
    let simulated: Vec<Asset> = helper
        .app
        .wrap()
        .query_wasm_smart(
            &pair,
            &QueryMsg::SimulateWithdraw {
                lp_amount: burn.into(),
            },
        )
        .unwrap();
    assert_eq!(share, expected);
    assert_eq!(simulated, expected);

    let luna_before = helper.coin_balance(&luna(), &owner());
    let amp_before = helper.coin_balance(&amp(), &owner());
    helper
        .withdraw_liquidity(&owner(), burn, vec![], None)
        .unwrap();
    assert_eq!(
        helper.coin_balance(&luna(), &owner()) - luna_before,
        expected[0].amount.u128()
    );
    assert_eq!(
        helper.coin_balance(&amp(), &owner()) - amp_before,
        expected[1].amount.u128()
    );

    let err = helper
        .app
        .wrap()
        .query_wasm_smart::<Uint128>(
            &pair,
            &QueryMsg::AssetBalanceAt {
                asset_info: native_asset_info("uluna".to_string()),
                block_height: 1u64.into(),
            },
        )
        .unwrap_err();
    assert!(err.to_string().contains("Query is not supported"));
}

#[test]
fn price_queries_follow_the_redemption_rate() {
    let mut helper = pool(5, false);
    let user = Addr::unchecked("user");
    let luna_info = helper.assets[&luna()].clone();
    let amp_info = helper.assets[&amp()].clone();
    let cumulative = |helper: &Helper, from: &AssetInfo, to: &AssetInfo| {
        helper
            .query_prices()
            .unwrap()
            .cumulative_prices
            .into_iter()
            .find(|(a, b, _)| a == from && b == to)
            .unwrap()
            .2
            .u128()
    };

    swap_luna(&mut helper, &user, 1000 * UNIT, None, None).unwrap();
    helper.app.next_block(1000);
    swap_luna(&mut helper, &user, 1000 * UNIT, None, None).unwrap();
    let amp_in_luna_start = cumulative(&helper, &amp_info, &luna_info);
    let luna_in_amp_start = cumulative(&helper, &luna_info, &amp_info);

    helper.app.next_block(1000);
    swap_luna(&mut helper, &user, 1000 * UNIT, None, None).unwrap();
    let amp_in_luna = cumulative(&helper, &amp_info, &luna_info) - amp_in_luna_start;
    let luna_in_amp = cumulative(&helper, &luna_info, &amp_info) - luna_in_amp_start;

    assert!(amp_in_luna > 0 && luna_in_amp > 0);
    assert!(close(amp_in_luna * 100, luna_in_amp * 625, 100));

    helper.app.next_block(1000);
    swap_luna(&mut helper, &user, 1000 * UNIT, None, None).unwrap();
    let observed = helper.observe_price(0).unwrap();
    let per_luna = Decimal::from_ratio(4u8, 10u8);
    let per_amp = Decimal::from_ratio(25u8, 10u8);
    let near = |price: Decimal, target: Decimal| {
        price.abs_diff(target) * Decimal::percent(10000) <= target
    };
    assert!(
        near(observed, per_luna) || near(observed, per_amp),
        "observed {observed}"
    );
    assert_eq!(helper.query_observe(0).unwrap().price, observed);
}

#[test]
fn swap_respects_belief_price_and_spread_limits() {
    let mut helper = pool(5, false);
    let user = Addr::unchecked("user");

    assert_eq!(
        swap_luna(
            &mut helper,
            &user,
            1000 * UNIT,
            None,
            Some(Decimal::percent(51))
        ),
        Err(ContractError::AllowedSpreadAssertion {})
    );

    let fair = Decimal::from_ratio(25u8, 10u8);
    let received = swap_luna(&mut helper, &user, 1000 * UNIT, Some(fair), None).unwrap();
    assert!(close(received, 400 * UNIT, 10));
    assert!(received < 400 * UNIT);

    let optimistic = Decimal::from_ratio(24u8, 10u8);
    assert_eq!(
        swap_luna(&mut helper, &user, 1000 * UNIT, Some(optimistic), None),
        Err(ContractError::MaxSpreadAssertion {})
    );
    swap_luna(
        &mut helper,
        &user,
        1000 * UNIT,
        Some(optimistic),
        Some(Decimal::percent(5)),
    )
    .unwrap();

    let pessimistic = Decimal::from_ratio(3u8, 1u8);
    swap_luna(&mut helper, &user, 1000 * UNIT, Some(pessimistic), None).unwrap();

    let err = swap_luna(&mut helper, &user, 1000 * UNIT, Some(Decimal::zero()), None).unwrap_err();
    assert!(err.to_string().contains("Invalid belief_price"));

    assert_eq!(
        swap_luna(&mut helper, &user, 30_000_000 * UNIT, None, None),
        Err(ContractError::MaxSpreadAssertion {})
    );
}

#[test]
fn withdrawal_enforces_minimum_amounts() {
    let mut helper = pool(5, false);
    let pair = helper.pair_addr.clone();
    let lp_token = helper.lp_token.clone();
    let burn = helper.native_balance(&lp_token, &owner()) / 10;
    let expected: Vec<Asset> = helper
        .app
        .wrap()
        .query_wasm_smart(
            &pair,
            &QueryMsg::Share {
                amount: burn.into(),
            },
        )
        .unwrap();
    let (luna_out, amp_out) = (expected[0].amount.u128(), expected[1].amount.u128());
    let amp_name = helper.assets[&amp()].to_string();

    let withdraw = |helper: &mut Helper, min: Vec<Asset>| {
        helper
            .withdraw_liquidity(&owner(), burn, vec![], Some(min))
            .map(|_| ())
            .map_err(contract_err)
    };

    let min = vec![helper.asset(&luna(), luna_out)];
    assert_eq!(
        withdraw(&mut helper, min),
        Err(ContractError::WrongAssetLength {
            expected: 2,
            actual: 1
        })
    );

    let min = vec![
        helper.asset(&luna(), luna_out),
        Asset {
            info: native_asset_info("ufoo".to_string()),
            amount: 1u8.into(),
        },
    ];
    assert_eq!(
        withdraw(&mut helper, min),
        Err(ContractError::AssetMismatch {})
    );

    let min = vec![
        helper.asset(&luna(), luna_out + 1),
        helper.asset(&amp(), amp_out),
    ];
    assert_eq!(
        withdraw(&mut helper, min),
        Err(ContractError::WithdrawSlippageViolation {
            asset_name: "uluna".to_string(),
            received: luna_out.into(),
            expected: (luna_out + 1).into(),
        })
    );

    let min = vec![
        helper.asset(&luna(), luna_out),
        helper.asset(&amp(), amp_out + 1),
    ];
    assert_eq!(
        withdraw(&mut helper, min),
        Err(ContractError::WithdrawSlippageViolation {
            asset_name: amp_name.clone(),
            received: amp_out.into(),
            expected: (amp_out + 1).into(),
        })
    );

    let min = vec![
        helper.asset(&amp(), amp_out + 1),
        helper.asset(&luna(), luna_out),
    ];
    assert_eq!(
        withdraw(&mut helper, min),
        Err(ContractError::WithdrawSlippageViolation {
            asset_name: amp_name,
            received: amp_out.into(),
            expected: (amp_out + 1).into(),
        })
    );

    let min = vec![
        helper.asset(&amp(), amp_out),
        helper.asset(&luna(), luna_out + 1),
    ];
    assert_eq!(
        withdraw(&mut helper, min),
        Err(ContractError::WithdrawSlippageViolation {
            asset_name: "uluna".to_string(),
            received: luna_out.into(),
            expected: (luna_out + 1).into(),
        })
    );

    let imbalanced = vec![helper.asset(&luna(), 1)];
    let err = helper
        .withdraw_liquidity(&owner(), burn, imbalanced, None)
        .unwrap_err();
    assert!(err
        .root_cause()
        .to_string()
        .contains("Imbalanced withdraw is currently disabled"));

    let err = helper
        .app
        .execute_contract(
            owner(),
            pair.clone(),
            &ExecuteMsg::WithdrawLiquidity {
                assets: vec![],
                min_assets_to_receive: None,
            },
            &[coin(1000, "uluna")],
        )
        .unwrap_err();
    assert!(err
        .root_cause()
        .to_string()
        .contains("Must send reserve token"));

    let luna_before = helper.coin_balance(&luna(), &owner());
    let amp_before = helper.coin_balance(&amp(), &owner());
    let min = vec![
        helper.asset(&amp(), amp_out),
        helper.asset(&luna(), luna_out),
    ];
    withdraw(&mut helper, min).unwrap();
    assert_eq!(
        helper.coin_balance(&luna(), &owner()) - luna_before,
        luna_out
    );
    assert_eq!(helper.coin_balance(&amp(), &owner()) - amp_before, amp_out);
}

#[test]
fn provide_validates_its_assets() {
    let mut helper = pool(5, false);
    let pair = helper.pair_addr.clone();
    let lp_token = helper.lp_token.clone();
    let user = Addr::unchecked("user");
    let provide = |assets: Vec<Asset>, auto_stake: Option<bool>, receiver: Option<String>| {
        ExecuteMsg::ProvideLiquidity {
            assets,
            slippage_tolerance: None,
            auto_stake,
            receiver,
            min_lp_to_receive: None,
        }
    };
    let foreign = |amount: u128| Asset {
        info: native_asset_info("ufoo".to_string()),
        amount: amount.into(),
    };
    helper.give_me_money(&[helper.asset(&luna(), 10_000 * UNIT)], &user);

    let assets = vec![helper.asset(&luna(), 0), helper.asset(&amp(), 0)];
    let err = helper
        .app
        .execute_contract(
            user.clone(),
            pair.clone(),
            &provide(assets, None, None),
            &[],
        )
        .unwrap_err();
    assert_eq!(contract_err(err), ContractError::InvalidZeroAmount {});

    let assets = vec![helper.asset(&luna(), 1000 * UNIT), foreign(0)];
    let err = helper
        .app
        .execute_contract(
            user.clone(),
            pair.clone(),
            &provide(assets, None, None),
            &[coin(1000 * UNIT, "uluna")],
        )
        .unwrap_err();
    assert_eq!(
        contract_err(err),
        ContractError::InvalidAsset("ufoo".to_string())
    );

    let assets = vec![
        helper.asset(&luna(), 1000 * UNIT),
        helper.asset(&amp(), 0),
        foreign(0),
    ];
    let err = helper
        .app
        .execute_contract(
            user.clone(),
            pair.clone(),
            &provide(assets, None, None),
            &[coin(1000 * UNIT, "uluna")],
        )
        .unwrap_err();
    assert_eq!(contract_err(err), ContractError::InvalidNumberOfAssets(2));

    let assets = vec![helper.asset(&luna(), 1000 * UNIT)];
    let err = helper
        .app
        .execute_contract(
            user.clone(),
            pair.clone(),
            &provide(assets, None, None),
            &[coin(1000 * UNIT, "uluna")],
        )
        .unwrap_err();
    assert_eq!(contract_err(err), ContractError::InvalidNumberOfAssets(2));

    let assets = vec![helper.asset(&luna(), 1000 * UNIT), helper.asset(&amp(), 0)];
    let err = helper
        .app
        .execute_contract(
            user.clone(),
            pair.clone(),
            &provide(assets.clone(), Some(true), None),
            &[coin(1000 * UNIT, "uluna")],
        )
        .unwrap_err();
    assert_eq!(contract_err(err), ContractError::AutoStakeError {});

    let one_sided = helper.simulate_provide(&assets).unwrap();
    assert!(one_sided.u128() < 1000 * UNIT);
    assert!(close(one_sided.u128(), 1000 * UNIT, 10));

    helper
        .app
        .execute_contract(
            user.clone(),
            pair.clone(),
            &provide(assets, None, Some("receiver".to_string())),
            &[coin(1000 * UNIT, "uluna")],
        )
        .unwrap();
    assert_eq!(helper.native_balance(&lp_token, &user), 0);
    assert_eq!(
        helper.native_balance(&lp_token, &Addr::unchecked("receiver")),
        one_sided.u128()
    );
}

#[test]
fn simulations_accept_an_explicit_counter_asset() {
    let helper = pool(5, false);
    let luna_info = helper.assets[&luna()].clone();
    let amp_info = helper.assets[&amp()].clone();
    let foreign = Asset {
        info: native_asset_info("ufoo".to_string()),
        amount: (1000 * UNIT).into(),
    };

    let offer = helper.asset(&luna(), 1000 * UNIT);
    let implied = helper.simulate_swap(&offer, None).unwrap();
    let explicit = helper.simulate_swap(&offer, Some(amp_info)).unwrap();
    assert_eq!(implied, explicit);
    assert!(close(implied.return_amount.u128(), 400 * UNIT, 10));
    assert!(implied.return_amount.u128() < 400 * UNIT);

    let err = helper.simulate_swap(&foreign, None).unwrap_err();
    assert!(err
        .to_string()
        .contains(&ContractError::AssetMismatch {}.to_string()));

    let ask = helper.asset(&amp(), 400 * UNIT);
    let implied = helper.simulate_reverse_swap(&ask, None).unwrap();
    let explicit = helper.simulate_reverse_swap(&ask, Some(luna_info)).unwrap();
    assert_eq!(implied, explicit);
    assert!(close(implied.offer_amount.u128(), 1000 * UNIT, 10));
    assert!(implied.offer_amount.u128() > 1000 * UNIT);

    let err = helper.simulate_reverse_swap(&foreign, None).unwrap_err();
    assert!(err
        .to_string()
        .contains(&ContractError::AssetMismatch {}.to_string()));
    let err = helper
        .simulate_reverse_swap(&ask, Some(foreign.info))
        .unwrap_err();
    assert!(err
        .to_string()
        .contains(&ContractError::AssetMismatch {}.to_string()));
}

#[test]
fn assets_with_different_decimals_trade_at_the_rate() {
    let lsd = TestCoin::cw20precise("LSD", 8);
    let mut helper = Helper::new(
        &owner(),
        Setup {
            test_coins: vec![luna(), lsd.clone()],
            amp: 100,
            fee_bps: 5,
            rates: vec![RateSource::new(&lsd, ERIS_HUB, "2.5")],
            registered: false,
        },
    )
    .unwrap();
    let lsd_unit = 100_000_000u128;
    let assets = [
        helper.asset(&luna(), 2_500_000 * UNIT),
        helper.asset(&lsd, 1_000_000 * lsd_unit),
    ];
    helper.provide_liquidity(&owner(), &assets, None).unwrap();
    assert!(close(
        helper.query_d().unwrap().u128(),
        5_000_000 * lsd_unit,
        1
    ));

    let user = Addr::unchecked("user");
    let offer = helper.asset(&luna(), 1000 * UNIT);
    helper.give_me_money(&[offer.clone()], &user);
    helper.swap(&user, &offer, None).unwrap();
    let received = helper.coin_balance(&lsd, &user);
    assert!(close(received, 400 * lsd_unit, 10));
    assert!(received < 400 * lsd_unit);

    let AssetInfo::Token { contract_addr } = helper.assets[&lsd].clone() else {
        unreachable!()
    };
    helper
        .app
        .execute_contract(
            user.clone(),
            contract_addr,
            &Cw20ExecuteMsg::Send {
                contract: helper.pair_addr.to_string(),
                amount: received.into(),
                msg: to_json_binary(&Cw20HookMsg::Swap {
                    ask_asset_info: None,
                    belief_price: None,
                    max_spread: None,
                    to: None,
                })
                .unwrap(),
            },
            &[],
        )
        .unwrap();
    let back = helper.coin_balance(&luna(), &user);
    assert!(back < 1000 * UNIT);
    assert!(close(back, 1000 * UNIT, 15));

    let ask = helper.asset(&lsd, 400 * lsd_unit);
    let reverse = helper.simulate_reverse_swap(&ask, None).unwrap();
    assert!(close(reverse.offer_amount.u128(), 1000 * UNIT, 10));
    let forward = helper
        .simulate_swap(&helper.asset(&luna(), reverse.offer_amount.u128()), None)
        .unwrap();
    assert!(forward.return_amount.u128() >= 400 * lsd_unit);
}

#[test]
fn migration_is_refused() {
    let mut deps = mock_dependencies();
    assert_eq!(
        migrate(deps.as_mut(), mock_env(), Empty {}),
        Err(ContractError::MigrationError {})
    );
}

#[test]
fn reads_the_terra_factory_storage_layout() {
    let config: FactoryConfig = from_json(
        br#"{"owner":"terra1k9j8rcyk87v5jvfla2m9wp200azegjz0eshl7n2pwv852a7ssceqsnn7pq","token_code_id":69,"generator_address":"terra1eywh4av8sln6r45pxq45ltj798htfy0cfcf7fy3pxc2gcv6uc07se4ch9x","fee_address":"terra1ygcvxp9s054q8u2q4hvl52ke393zvgj0sllahlycm4mj8dm96zjsa45rzk","whitelist_code_id":70,"coin_registry_address":"terra1zuf8fla02926nhpfvk09k2pg6qv9aayflp0qt4a0msppu2h4exqs6af275"}"#,
    )
    .unwrap();
    assert_eq!(
        config.fee_address.unwrap().as_str(),
        "terra1ygcvxp9s054q8u2q4hvl52ke393zvgj0sllahlycm4mj8dm96zjsa45rzk"
    );

    let pair_config: PairConfig = from_json(
        br#"{"code_id":4036,"pair_type":{"custom":"transmuter"},"total_fee_bps":0,"maker_fee_bps":0,"is_disabled":false,"is_generator_disabled":false,"permissioned":true}"#,
    )
    .unwrap();
    assert_eq!(pair_config.pair_type.to_string(), "custom-transmuter");

    let pair_config: PairConfig = from_json(
        br#"{"code_id":4121,"pair_type":{"custom":"lsd"},"total_fee_bps":5,"maker_fee_bps":3333,"is_disabled":false,"is_generator_disabled":false,"permissioned":true}"#,
    )
    .unwrap();
    assert_eq!(pair_config.maker_fee_bps, 3333);
    assert_eq!(
        pair_config.pair_type.to_string(),
        PairType::Custom("lsd".to_string()).to_string()
    );
    assert_eq!(pair_config.pair_type.to_string(), "custom-lsd");
}
