#![cfg(not(tarpaulin_include))]
#![allow(clippy::result_large_err)]

use astroport::asset::AssetInfo;
use astroport::pair::Cw20HookMsg;
use astroport_test::coins::TestCoin;
use astroport_test::cw_multi_test::Executor;
use cosmwasm_std::{to_json_binary, Addr, Decimal};
use cw20::Cw20ExecuteMsg;

use astroport_pair_lsd::error::ContractError;

use crate::helper::{AppExtension, Helper, RateSource, Setup, ERIS_ARB_VAULT, ERIS_HUB};

mod helper;

const UNIT: u128 = 1_000_000;

fn luna() -> TestCoin {
    TestCoin::native("uluna")
}

fn amp() -> TestCoin {
    TestCoin::cw20("ampLUNA")
}

fn arb() -> TestCoin {
    TestCoin::cw20("arbLUNA")
}

fn owner() -> Addr {
    Addr::unchecked("owner")
}

fn empty_pool(limit: Decimal, fee_bps: u16, amp_coeff: u64) -> Helper {
    let mut source = RateSource::new(&amp(), ERIS_HUB, "2.5");
    source.max_daily_increase = limit;
    source.max_daily_decrease = limit;
    Helper::new(
        &owner(),
        Setup {
            test_coins: vec![luna(), amp()],
            amp: amp_coeff,
            fee_bps,
            rates: vec![source],
            registered: false,
        },
    )
    .unwrap()
}

fn pool_with(limit: Decimal, fee_bps: u16, amp_coeff: u64) -> Helper {
    let mut helper = empty_pool(limit, fee_bps, amp_coeff);
    let assets = [
        helper.asset(&luna(), 2_500_000 * UNIT),
        helper.asset(&amp(), 1_000_000 * UNIT),
    ];
    helper.provide_liquidity(&owner(), &assets, None).unwrap();
    helper
}

fn pool(fee_bps: u16) -> Helper {
    pool_with(Decimal::permille(5), fee_bps, 100)
}

fn swap(helper: &mut Helper, user: &Addr, from: &TestCoin, to: &TestCoin, amount: u128) -> u128 {
    let offer = helper.asset(from, amount);
    helper.give_me_money(&[offer.clone()], user);
    let before = helper.coin_balance(to, user);
    helper.swap(user, &offer, None).unwrap();
    helper.coin_balance(to, user) - before
}

fn try_swap(helper: &mut Helper, from: &TestCoin, amount: u128) -> Result<(), ContractError> {
    let user = Addr::unchecked("prober");
    let offer = helper.asset(from, amount);
    helper.give_me_money(&[offer.clone()], &user);
    helper
        .swap(&user, &offer, None)
        .map(|_| ())
        .map_err(|err| err.downcast().unwrap())
}

fn dump_amp(helper: &mut Helper, user: &Addr, amount: u128) -> Result<u128, ContractError> {
    let offer = helper.asset(&amp(), amount);
    helper.give_me_money(&[offer.clone()], user);
    let before = helper.coin_balance(&luna(), user);
    let AssetInfo::Token { contract_addr } = offer.info else {
        unreachable!()
    };
    let msg = Cw20ExecuteMsg::Send {
        contract: helper.pair_addr.to_string(),
        amount: offer.amount,
        msg: to_json_binary(&Cw20HookMsg::Swap {
            ask_asset_info: None,
            belief_price: None,
            max_spread: Some(Decimal::percent(50)),
            to: None,
        })
        .unwrap(),
    };
    helper
        .app
        .execute_contract(user.clone(), contract_addr, &msg, &[])
        .map_err(|err| err.downcast::<ContractError>().unwrap())?;
    Ok(helper.coin_balance(&luna(), user) - before)
}

#[test]
fn one_daily_step_per_day_at_the_maximum_limit() {
    let mut helper = pool_with(Decimal::percent(10), 5, 100);
    let attacker = Addr::unchecked("attacker");
    let fair = 800_000 * UNIT * 5 / 2;

    helper.app.next_block(86400);

    helper.set_rate(&amp(), ERIS_HUB, "2.75");
    swap(&mut helper, &attacker, &luna(), &amp(), 10);

    helper.set_rate(&amp(), ERIS_HUB, "3.025");
    assert!(matches!(
        dump_amp(&mut helper, &attacker, 800_000 * UNIT),
        Err(ContractError::RateOutOfBounds { .. })
    ));

    helper.set_rate(&amp(), ERIS_HUB, "2.75");
    let luna_out = dump_amp(&mut helper, &attacker, 800_000 * UNIT).unwrap();
    assert!(luna_out - fair < 200_000 * UNIT);
}

#[test]
fn idle_time_does_not_widen_the_allowance() {
    let mut helper = pool(5);
    let attacker = Addr::unchecked("attacker");

    helper.app.next_block(30 * 86400);

    for rate in ["2.875", "2.52", "2.125", "2.48"] {
        helper.set_rate(&amp(), ERIS_HUB, rate);
        assert!(matches!(
            dump_amp(&mut helper, &attacker, 800_000 * UNIT),
            Err(ContractError::RateOutOfBounds { .. })
        ));
    }

    helper.set_rate(&amp(), ERIS_HUB, "2.5125");
    dump_amp(&mut helper, &attacker, 800_000 * UNIT).unwrap();
}

#[test]
fn withdrawal_ignores_the_rate_source() {
    let mut helper = pool_with(Decimal::percent(10), 5, 100);

    helper.app.next_block(10 * 86400);
    for rate in [
        "0.000000000000000001",
        "0.000001",
        "0",
        "1000000000000000000",
    ] {
        helper.set_rate(&amp(), ERIS_HUB, rate);
        helper
            .withdraw_liquidity(&owner(), UNIT, vec![], None)
            .unwrap();
    }
}

#[test]
fn one_sided_deposit_does_not_capture_a_rate_step() {
    let value = |luna: u128, amp: u128| luna + amp * 250_075 / 100_000;

    for amp_coeff in [100u64, 500, 2000] {
        for x in [25_000u128, 150_000, 750_000, 3_000_000] {
            let x = x * UNIT;
            let mut helper = pool_with(Decimal::permille(5), 5, amp_coeff);
            let attacker = Addr::unchecked("attacker");

            let deposit = [helper.asset(&luna(), x), helper.asset(&amp(), 0)];
            helper.give_me_money(&deposit, &attacker);
            helper.provide_liquidity(&attacker, &deposit, None).unwrap();
            let shares = helper.native_balance(&helper.lp_token, &attacker);

            helper.set_rate(&amp(), ERIS_HUB, "2.50075");

            helper
                .withdraw_liquidity(&attacker, shares, vec![], None)
                .unwrap();
            let out = value(
                helper.coin_balance(&luna(), &attacker),
                helper.coin_balance(&amp(), &attacker),
            );
            assert!(out < x, "amp {amp_coeff}, deposit {x}: got {out}");
        }
    }
}

#[test]
fn swapping_around_a_rate_step_loses_the_fee() {
    let mut helper = pool(5);
    let attacker = Addr::unchecked("attacker");
    let x = 500_000 * UNIT;

    let amp_got = swap(&mut helper, &attacker, &luna(), &amp(), x);
    helper.set_rate(&amp(), ERIS_HUB, "2.50075");
    let offer = helper.asset(&amp(), amp_got);
    helper.swap(&attacker, &offer, None).unwrap();

    assert!(helper.coin_balance(&luna(), &attacker) < x);
}

#[test]
fn dust_swaps_round_toward_the_pool() {
    for fee_bps in [0u16, 5, 100] {
        let mut helper = pool(fee_bps);
        let user = Addr::unchecked("user");

        let mut luna_out = 0;
        for _ in 0..50 {
            luna_out += swap(&mut helper, &user, &amp(), &luna(), 1);
        }
        assert!(luna_out <= 125);

        let mut amp_out = 0;
        for _ in 0..25 {
            amp_out += swap(&mut helper, &user, &luna(), &amp(), 5);
        }
        assert!(amp_out <= 50);
    }
}

#[test]
fn zero_output_swap_is_rejected() {
    let mut helper = pool(5);

    let offer = helper.asset(&luna(), 1);
    assert_eq!(
        helper
            .simulate_swap(&offer, None)
            .unwrap()
            .return_amount
            .u128(),
        0
    );
    assert_eq!(
        try_swap(&mut helper, &luna(), 1),
        Err(ContractError::InvalidZeroAmount {})
    );
}

#[test]
fn simulations_match_execution() {
    let mut helper = pool(5);
    let user = Addr::unchecked("user");
    helper.set_rate(&amp(), ERIS_HUB, "2.5113");

    for (from, to, amount) in [
        (luna(), amp(), 7u128),
        (luna(), amp(), 123_456_789),
        (amp(), luna(), 3),
        (amp(), luna(), 9_876_543_211),
        (luna(), amp(), 19_000 * UNIT + 1),
    ] {
        let offer = helper.asset(&from, amount);
        let sim = helper.simulate_swap(&offer, None).unwrap();
        let got = swap(&mut helper, &user, &from, &to, amount);
        assert_eq!(got, sim.return_amount.u128());
    }
}

#[test]
fn reverse_simulation_covers_the_ask() {
    let mut helper = pool(5);
    let user = Addr::unchecked("user");
    helper.set_rate(&amp(), ERIS_HUB, "2.5113");

    for (from, to) in [(luna(), amp()), (amp(), luna())] {
        for ask in [
            1u128,
            2,
            7,
            1_000,
            1_001,
            33_333,
            400 * UNIT,
            777 * UNIT + 13,
            5_000 * UNIT,
            123_456_789_123,
        ] {
            let ask_asset = helper.asset(&to, ask);
            let offer = helper
                .simulate_reverse_swap(&ask_asset, None)
                .unwrap()
                .offer_amount
                .u128();
            let got = swap(&mut helper, &user, &from, &to, offer);
            assert!(got >= ask, "ask {ask}, offer {offer}, got {got}");
            assert!(got - ask <= 8, "ask {ask}, offer {offer}, got {got}");
        }
    }
}

#[test]
fn balanced_round_trip_returns_no_more_than_the_deposit() {
    for new_rate in ["2.5", "2.5124", "2.4876"] {
        let mut helper = pool(5);
        let user = Addr::unchecked("user");

        let assets = [
            helper.asset(&luna(), 250_000 * UNIT + 7),
            helper.asset(&amp(), 100_000 * UNIT + 3),
        ];
        helper.give_me_money(&assets, &user);
        helper.provide_liquidity(&user, &assets, None).unwrap();
        let shares = helper.native_balance(&helper.lp_token, &user);
        helper.set_rate(&amp(), ERIS_HUB, new_rate);
        helper
            .withdraw_liquidity(&user, shares, vec![], None)
            .unwrap();
        assert!(helper.coin_balance(&luna(), &user) <= 250_000 * UNIT + 7);
        assert!(helper.coin_balance(&amp(), &user) <= 100_000 * UNIT + 3);
    }
}

#[test]
fn small_provide_withdraw_cycles_do_not_grow_holdings() {
    let mut helper = pool(5);
    let user = Addr::unchecked("user");
    let start = [helper.asset(&luna(), 1000), helper.asset(&amp(), 1000)];
    helper.give_me_money(&start, &user);

    for i in 0..100u128 {
        let l = helper.coin_balance(&luna(), &user).min(3 + i % 7);
        let a = helper.coin_balance(&amp(), &user).min(1 + i % 3);
        let assets = [helper.asset(&luna(), l), helper.asset(&amp(), a)];
        if helper.provide_liquidity(&user, &assets, None).is_err() {
            continue;
        }
        let shares = helper.native_balance(&helper.lp_token, &user);
        helper
            .withdraw_liquidity(&user, shares, vec![], None)
            .unwrap();
    }
    let l = helper.coin_balance(&luna(), &user);
    let a = helper.coin_balance(&amp(), &user);
    assert!(l * 2 + a * 5 <= 1000 * 2 + 1000 * 5);
}

#[test]
fn first_depositor_donation_loses() {
    let mut helper = empty_pool(Decimal::permille(5), 5, 100);
    let attacker = Addr::unchecked("attacker");
    let victim = Addr::unchecked("victim");
    let pair = helper.pair_addr.clone();

    let first = [helper.asset(&luna(), 600), helper.asset(&amp(), 240)];
    helper.give_me_money(&first, &attacker);
    helper.provide_liquidity(&attacker, &first, None).unwrap();
    let attacker_shares = helper.native_balance(&helper.lp_token, &attacker);

    let donation = [
        helper.asset(&luna(), 2_500 * UNIT),
        helper.asset(&amp(), 1_000 * UNIT),
    ];
    helper.give_me_money(&donation, &pair);
    helper.give_me_money(&donation, &victim);
    helper.provide_liquidity(&victim, &donation, None).unwrap();

    helper
        .withdraw_liquidity(&attacker, attacker_shares, vec![], None)
        .unwrap();
    let got =
        helper.coin_balance(&luna(), &attacker) + helper.coin_balance(&amp(), &attacker) * 5 / 2;
    assert!(got < 600 + 600 + 5_000 * UNIT);
}

#[test]
fn two_provider_round_trips_lose_the_fee() {
    let mut helper = Helper::new(
        &owner(),
        Setup {
            test_coins: vec![amp(), arb()],
            amp: 100,
            fee_bps: 5,
            rates: vec![
                RateSource::new(&amp(), ERIS_HUB, "2.5"),
                RateSource::new(&arb(), ERIS_ARB_VAULT, "3.2"),
            ],
            registered: false,
        },
    )
    .unwrap();
    let assets = [
        helper.asset(&amp(), 320_000 * UNIT),
        helper.asset(&arb(), 250_000 * UNIT),
    ];
    helper.provide_liquidity(&owner(), &assets, None).unwrap();
    let user = Addr::unchecked("user");

    let mut amount = 10_000 * UNIT;
    helper.give_me_money(&[helper.asset(&amp(), amount)], &user);
    for _ in 0..20 {
        helper.app.next_block(6);
        let offer = helper.asset(&amp(), amount);
        helper.swap(&user, &offer, None).unwrap();
        let got = helper.coin_balance(&arb(), &user);
        let offer = helper.asset(&arb(), got);
        helper.swap(&user, &offer, None).unwrap();
        let back = helper.coin_balance(&amp(), &user);
        assert!(back < amount);
        amount = back;
    }
}

#[test]
fn mixed_decimals_dust_buys_nothing() {
    let lsd = TestCoin::cw20precise("LSDX", 18);
    let mut helper = Helper::new(
        &owner(),
        Setup {
            test_coins: vec![luna(), lsd.clone()],
            amp: 100,
            fee_bps: 5,
            rates: vec![RateSource::new(&lsd, ERIS_HUB, "1.1")],
            registered: false,
        },
    )
    .unwrap();
    let assets = [
        helper.asset(&luna(), 1_100_000 * UNIT),
        helper.asset(&lsd, 1_000_000 * 10u128.pow(18)),
    ];
    helper.provide_liquidity(&owner(), &assets, None).unwrap();
    let user = Addr::unchecked("user");

    assert_eq!(
        try_swap(&mut helper, &lsd, 1),
        Err(ContractError::InvalidZeroAmount {})
    );

    let got = swap(&mut helper, &user, &luna(), &lsd, 1000 * UNIT);
    let back = swap(&mut helper, &user, &lsd, &luna(), got);
    assert!(back < 1000 * UNIT);
}

#[test]
fn reverse_simulation_covers_the_ask_at_a_rate_below_one() {
    let lsd = TestCoin::cw20("LSD");
    let mut helper = Helper::new(
        &owner(),
        Setup {
            test_coins: vec![amp(), lsd.clone()],
            amp: 100,
            fee_bps: 0,
            rates: vec![RateSource::new(&lsd, ERIS_HUB, "0.1")],
            registered: false,
        },
    )
    .unwrap();
    let assets = [
        helper.asset(&amp(), 1000 * UNIT),
        helper.asset(&lsd, 10_000 * UNIT),
    ];
    helper.provide_liquidity(&owner(), &assets, None).unwrap();
    let user = Addr::unchecked("user");

    for ask in [1u128, 9, 101, 1_005, 77_777, 3 * UNIT] {
        let ask_asset = helper.asset(&lsd, ask);
        let offer = helper
            .simulate_reverse_swap(&ask_asset, None)
            .unwrap()
            .offer_amount;
        let offer_asset = helper.asset(&amp(), offer.u128());
        helper.give_me_money(&[offer_asset.clone()], &user);
        let before = helper.coin_balance(&lsd, &user);
        let AssetInfo::Token { contract_addr } = offer_asset.info else {
            unreachable!()
        };
        let msg = Cw20ExecuteMsg::Send {
            contract: helper.pair_addr.to_string(),
            amount: offer,
            msg: to_json_binary(&Cw20HookMsg::Swap {
                ask_asset_info: None,
                belief_price: None,
                max_spread: Some(Decimal::percent(50)),
                to: None,
            })
            .unwrap(),
        };
        helper
            .app
            .execute_contract(user.clone(), contract_addr, &msg, &[])
            .unwrap();
        let got = helper.coin_balance(&lsd, &user) - before;
        assert!(got >= ask, "ask {ask}, offer {offer}, got {got}");
    }
}

#[test]
fn oversized_one_sided_deposit_is_an_error() {
    let mut helper = empty_pool(Decimal::permille(5), 100, 100);
    let first = [helper.asset(&luna(), 2_500_000), helper.asset(&amp(), UNIT)];
    helper.provide_liquidity(&owner(), &first, None).unwrap();

    let huge = [
        helper.asset(&luna(), 1_000_000_000 * UNIT),
        helper.asset(&amp(), 0),
    ];
    assert!(helper.simulate_provide(&huge).is_err());
    assert!(helper.provide_liquidity(&owner(), &huge, None).is_err());
}

#[test]
fn dust_withdrawal_skips_zero_refunds() {
    let mut helper = pool(5);
    let amp_before = helper.coin_balance(&amp(), &owner());

    helper
        .withdraw_liquidity(&owner(), 2, vec![], None)
        .unwrap();
    assert_eq!(helper.coin_balance(&amp(), &owner()), amp_before);
}

#[test]
fn reverse_simulation_rejects_more_than_the_pool_holds() {
    let helper = pool(0);
    let ask = helper.asset(&luna(), 2_500_000 * UNIT - 2);
    assert!(helper.simulate_reverse_swap(&ask, None).is_err());
}
