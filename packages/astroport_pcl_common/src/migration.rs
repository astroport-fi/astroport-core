use cosmwasm_schema::cw_serde;
use cosmwasm_std::{Addr, Decimal, Decimal256, StdResult, Storage, Uint128};
use cw_storage_plus::Item;

use astroport::asset::{AssetInfo, PairInfo};
use astroport::pair::FeeShareConfig;

use crate::consts::DEFAULT_REPEG_PROFIT_FLOOR;
use crate::state::{AmpGamma, Config, PoolParams, PoolState, PriceState};

#[cw_serde]
struct LegacyConfig {
    pair_info: PairInfo,
    factory_addr: Addr,
    block_time_last: u64,
    cumulative_prices: Vec<(AssetInfo, AssetInfo, Uint128)>,
    pool_params: LegacyPoolParams,
    pool_state: LegacyPoolState,
    owner: Option<Addr>,
    track_asset_balances: bool,
    fee_share: Option<FeeShareConfig>,
    tracker_addr: Option<Addr>,
}

#[cw_serde]
struct LegacyPoolParams {
    mid_fee: Decimal,
    out_fee: Decimal,
    fee_gamma: Decimal,
    repeg_profit_threshold: Decimal,
    min_price_scale_delta: Decimal,
    ma_half_time: u64,
    #[serde(default)]
    allowed_xcp_profit_drop: Decimal,
    #[serde(default)]
    xcp_profit_losses_threshold: Decimal,
    #[serde(default)]
    min_trade_size: Option<[Decimal; 2]>,
}

#[cw_serde]
struct LegacyPoolState {
    initial: AmpGamma,
    future: AmpGamma,
    future_time: u64,
    initial_time: u64,
    price_state: LegacyPriceState,
}

#[cw_serde]
struct LegacyPriceState {
    oracle_price: Decimal256,
    last_price: Decimal256,
    price_scale: Decimal256,
    last_price_update: u64,
    xcp_profit: Decimal256,
    xcp_profit_real: Decimal256,
    #[serde(default)]
    xcp_profit_losses: Decimal256,
}

/// Rewrites a config stored by versions which tracked allowed xCP profit losses.
/// A config which is already in the current format is left as is.
pub fn migrate_legacy_config(storage: &mut dyn Storage) -> StdResult<()> {
    if Item::<Config>::new("config").load(storage).is_ok() {
        return Ok(());
    }
    let legacy: LegacyConfig = Item::new("config").load(storage)?;

    let config = Config {
        pair_info: legacy.pair_info,
        factory_addr: legacy.factory_addr,
        block_time_last: legacy.block_time_last,
        cumulative_prices: legacy.cumulative_prices,
        pool_params: PoolParams {
            mid_fee: legacy.pool_params.mid_fee,
            out_fee: legacy.pool_params.out_fee,
            fee_gamma: legacy.pool_params.fee_gamma,
            repeg_profit_threshold: legacy.pool_params.repeg_profit_threshold,
            min_price_scale_delta: legacy.pool_params.min_price_scale_delta,
            ma_half_time: legacy.pool_params.ma_half_time,
            min_trade_size: legacy.pool_params.min_trade_size,
            repeg_profit_floor: DEFAULT_REPEG_PROFIT_FLOOR,
        },
        pool_state: PoolState {
            initial: legacy.pool_state.initial,
            future: legacy.pool_state.future,
            future_time: legacy.pool_state.future_time,
            initial_time: legacy.pool_state.initial_time,
            price_state: PriceState {
                oracle_price: legacy.pool_state.price_state.oracle_price,
                last_price: legacy.pool_state.price_state.last_price,
                price_scale: legacy.pool_state.price_state.price_scale,
                last_price_update: legacy.pool_state.price_state.last_price_update,
                xcp_profit: legacy.pool_state.price_state.xcp_profit,
                xcp_profit_real: legacy.pool_state.price_state.xcp_profit_real,
                xcp_profit_base: None,
            },
        },
        owner: legacy.owner,
        track_asset_balances: legacy.track_asset_balances,
        fee_share: legacy.fee_share,
        tracker_addr: legacy.tracker_addr,
    };

    Item::new("config").save(storage, &config)
}

#[cfg(test)]
mod tests {
    use cosmwasm_std::testing::MockStorage;

    use super::*;

    #[test]
    fn legacy_config_is_rewritten() {
        let mut storage = MockStorage::new();
        let stored = br#"{"pair_info":{"asset_infos":[{"native_token":{"denom":"a"}},{"native_token":{"denom":"b"}}],"contract_addr":"pair","liquidity_token":"lp","pair_type":{"custom":"concentrated"}},"factory_addr":"factory","block_time_last":1,"cumulative_prices":[],"pool_params":{"mid_fee":"0.0026","out_fee":"0.0045","fee_gamma":"0.00023","repeg_profit_threshold":"0.000002","min_price_scale_delta":"0.000146","ma_half_time":600,"allowed_xcp_profit_drop":"0.000000000001","xcp_profit_losses_threshold":"0.00000000001","min_trade_size":null},"pool_state":{"initial":{"amp":"0","gamma":"0"},"future":{"amp":"40","gamma":"0.000145"},"future_time":0,"initial_time":0,"price_state":{"oracle_price":"2","last_price":"2","price_scale":"2","last_price_update":1,"xcp_profit":"1.02","xcp_profit_real":"1.01","xcp_profit_losses":"0.000000000001"}},"owner":null,"track_asset_balances":false,"fee_share":null,"tracker_addr":null}"#;
        storage.set(b"config", stored);

        let item: Item<Config> = Item::new("config");
        item.load(&storage).unwrap_err();

        migrate_legacy_config(&mut storage).unwrap();

        let config = item.load(&storage).unwrap();
        assert_eq!(config.pool_params.repeg_profit_floor, Decimal::percent(50));
        assert_eq!(config.pool_params.ma_half_time, 600);
        let price_state = config.pool_state.price_state;
        assert_eq!(price_state.xcp_profit_base, None);
        assert_eq!(price_state.xcp_profit.to_string(), "1.02");
        assert_eq!(price_state.xcp_profit_real.to_string(), "1.01");

        let migrated = storage.get(b"config");
        migrate_legacy_config(&mut storage).unwrap();
        assert_eq!(storage.get(b"config"), migrated);
    }
}
