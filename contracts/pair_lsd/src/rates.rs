use cosmwasm_schema::serde::Deserialize;
use cosmwasm_std::{
    Decimal, Decimal256, Deps, DepsMut, Env, QuerierWrapper, StdError, StdResult, Storage, Uint128,
    Uint256, WasmQuery,
};
use itertools::Itertools;

use astroport::asset::{AssetInfo, DecimalAsset};

use crate::error::ContractError;
use crate::msg::{RateProviderInfo, RateProviderParams};
use crate::state::{Config, RateProvider, RATE_PROVIDERS};

pub const RATE_WINDOW: u64 = 86400;
pub const MAX_DAILY_RATE_CHANGE: Decimal = Decimal::percent(10);
pub const INITIAL_RATE_TOLERANCE: Decimal = Decimal::percent(1);

#[derive(Deserialize)]
#[serde(crate = "cosmwasm_schema::serde")]
struct ExchangeRate {
    exchange_rate: Decimal256,
}

#[derive(Deserialize)]
#[serde(crate = "cosmwasm_schema::serde")]
struct RateResponse {
    exchange_rate: Option<Decimal256>,
    state: Option<ExchangeRate>,
}

pub struct Rates(Vec<(AssetInfo, Decimal256)>);

impl Rates {
    pub fn of(&self, info: &AssetInfo) -> Decimal256 {
        self.0
            .iter()
            .find(|(asset_info, _)| asset_info == info)
            .map(|(_, rate)| *rate)
            .unwrap_or(Decimal256::one())
    }

    pub fn scale_amount(&self, info: &AssetInfo, amount: Decimal256) -> StdResult<Decimal256> {
        Ok(amount.checked_mul(self.of(info))?)
    }

    pub fn scale(&self, asset: &DecimalAsset) -> StdResult<DecimalAsset> {
        Ok(DecimalAsset {
            info: asset.info.clone(),
            amount: self.scale_amount(&asset.info, asset.amount)?,
        })
    }

    pub fn unscale(&self, info: &AssetInfo, amount: Uint128) -> StdResult<Uint128> {
        let rate = self.of(info);
        let unscaled = Uint256::from(amount)
            .checked_multiply_ratio(Decimal256::one().atomics(), rate.atomics())
            .map_err(|err| StdError::generic_err(err.to_string()))?;
        Ok(unscaled.try_into()?)
    }

    pub fn unscale_up(&self, info: &AssetInfo, amount: Uint128) -> StdResult<Uint128> {
        let rate = self.of(info);
        let unscaled = Uint256::from(amount)
            .checked_mul_ceil((Decimal256::one().atomics(), rate.atomics()))
            .map_err(|err| StdError::generic_err(err.to_string()))?;
        Ok(unscaled.try_into()?)
    }
}

pub fn query_rate(querier: &QuerierWrapper, provider: &RateProvider) -> StdResult<Decimal256> {
    let resp: RateResponse = querier.query(
        &WasmQuery::Smart {
            contract_addr: provider.contract.to_string(),
            msg: provider.query.clone(),
        }
        .into(),
    )?;

    resp.exchange_rate
        .or(resp.state.map(|state| state.exchange_rate))
        .filter(|rate| !rate.is_zero())
        .ok_or_else(|| StdError::generic_err("Rate provider returned no exchange_rate"))
}

fn allowances(provider: &RateProvider, now: u64) -> (Decimal256, Decimal256) {
    let elapsed = now.saturating_sub(provider.updated_at).min(RATE_WINDOW);
    let refilled = |allowance: Decimal256, limit: Decimal| {
        let limit = Decimal256::from(limit);
        (allowance + limit * Decimal256::from_ratio(elapsed, RATE_WINDOW)).min(limit)
    };

    (
        refilled(provider.increase_allowance, provider.max_daily_increase),
        refilled(provider.decrease_allowance, provider.max_daily_decrease),
    )
}

fn accept_rate(
    querier: &QuerierWrapper,
    env: &Env,
    info: &AssetInfo,
    mut provider: RateProvider,
    clamp: bool,
) -> Result<RateProvider, ContractError> {
    let mut rate = query_rate(querier, &provider)?;
    let now = env.block.time.seconds();
    let (increase, decrease) = allowances(&provider, now);
    let lower = provider.last_rate * (Decimal256::one() - decrease);
    let upper = provider.last_rate * (Decimal256::one() + increase);
    let relative = |rate: Decimal256| -> StdResult<Decimal256> {
        rate.abs_diff(provider.last_rate)
            .atomics()
            .checked_mul_ceil((Decimal256::one().atomics(), provider.last_rate.atomics()))
            .map(Decimal256::new)
            .map_err(|err| StdError::generic_err(err.to_string()))
    };
    let allowance = if rate > provider.last_rate {
        increase
    } else {
        decrease
    };

    let mut moved = relative(rate)?;
    if moved > allowance {
        if !clamp {
            return Err(ContractError::RateOutOfBounds {
                asset: info.to_string(),
                rate,
                lower,
                upper,
            });
        }
        rate = rate.clamp(lower, upper);
        moved = relative(rate)?.min(allowance);
    }

    provider.increase_allowance = increase.saturating_sub(moved);
    provider.decrease_allowance = decrease.saturating_sub(moved);
    provider.last_rate = rate;
    provider.updated_at = now;

    Ok(provider)
}

fn accepted_providers(
    deps: Deps,
    env: &Env,
    config: &Config,
    clamp: bool,
) -> Result<Vec<(AssetInfo, Option<RateProvider>)>, ContractError> {
    config
        .pair_info
        .asset_infos
        .iter()
        .map(|info| {
            let provider = RATE_PROVIDERS
                .may_load(deps.storage, info.to_string())?
                .map(|provider| accept_rate(&deps.querier, env, info, provider, clamp))
                .transpose()?;
            Ok((info.clone(), provider))
        })
        .collect()
}

fn rates_of(providers: &[(AssetInfo, Option<RateProvider>)]) -> Rates {
    Rates(
        providers
            .iter()
            .map(|(info, provider)| {
                let rate = provider
                    .as_ref()
                    .map(|provider| provider.last_rate)
                    .unwrap_or(Decimal256::one());
                (info.clone(), rate)
            })
            .collect(),
    )
}

pub fn load_rates(deps: Deps, env: &Env, config: &Config) -> Result<Rates, ContractError> {
    Ok(rates_of(&accepted_providers(deps, env, config, false)?))
}

pub fn update_rates(deps: DepsMut, env: &Env, config: &Config) -> Result<Rates, ContractError> {
    save_rates(deps, env, config, false)
}

pub fn sync_rates(deps: DepsMut, env: &Env, config: &Config) -> Result<Rates, ContractError> {
    save_rates(deps, env, config, true)
}

fn save_rates(
    deps: DepsMut,
    env: &Env,
    config: &Config,
    clamp: bool,
) -> Result<Rates, ContractError> {
    let providers = accepted_providers(deps.as_ref(), env, config, clamp)?;

    for (info, provider) in &providers {
        if let Some(provider) = provider {
            RATE_PROVIDERS.save(deps.storage, info.to_string(), provider)?;
        }
    }

    Ok(rates_of(&providers))
}

pub fn last_rates(storage: &dyn Storage, config: &Config) -> StdResult<Rates> {
    config
        .pair_info
        .asset_infos
        .iter()
        .map(|info| {
            let rate = RATE_PROVIDERS
                .may_load(storage, info.to_string())?
                .map(|provider| provider.last_rate)
                .unwrap_or(Decimal256::one());
            Ok((info.clone(), rate))
        })
        .collect::<StdResult<Vec<_>>>()
        .map(Rates)
}

pub fn rate_provider_info(
    querier: &QuerierWrapper,
    env: &Env,
    asset_info: &AssetInfo,
    provider: RateProvider,
) -> RateProviderInfo {
    let (increase_allowance, decrease_allowance) = allowances(&provider, env.block.time.seconds());

    RateProviderInfo {
        asset_info: asset_info.clone(),
        rate: query_rate(querier, &provider).ok(),
        contract: provider.contract,
        query: provider.query,
        max_daily_increase: provider.max_daily_increase,
        max_daily_decrease: provider.max_daily_decrease,
        last_rate: provider.last_rate,
        increase_allowance,
        decrease_allowance,
        updated_at: provider.updated_at,
    }
}

pub fn init_rate_provider(
    deps: DepsMut,
    env: &Env,
    asset_infos: &[AssetInfo],
    params: RateProviderParams,
) -> Result<(), ContractError> {
    if !asset_infos.contains(&params.asset_info) {
        return Err(ContractError::InvalidAsset(params.asset_info.to_string()));
    }
    if params.max_daily_increase > MAX_DAILY_RATE_CHANGE
        || params.max_daily_decrease > MAX_DAILY_RATE_CHANGE
    {
        return Err(ContractError::RateLimitOutOfBounds {});
    }

    let mut provider = RateProvider {
        contract: deps.api.addr_validate(&params.contract)?,
        query: params.query,
        max_daily_increase: params.max_daily_increase,
        max_daily_decrease: params.max_daily_decrease,
        last_rate: Decimal256::one(),
        increase_allowance: params.max_daily_increase.into(),
        decrease_allowance: params.max_daily_decrease.into(),
        updated_at: env.block.time.seconds(),
    };
    provider.last_rate = query_rate(&deps.querier, &provider)?;

    let deviation = provider.last_rate.abs_diff(params.expected_rate);
    if deviation > params.expected_rate * Decimal256::from(INITIAL_RATE_TOLERANCE) {
        return Err(ContractError::UnexpectedInitialRate {
            asset: params.asset_info.to_string(),
            rate: provider.last_rate,
            expected: params.expected_rate,
        });
    }
    RATE_PROVIDERS.save(deps.storage, params.asset_info.to_string(), &provider)?;

    Ok(())
}

pub fn check_rate_providers(params: &[RateProviderParams]) -> Result<(), ContractError> {
    if params.is_empty() {
        return Err(ContractError::RateProviderMissing {});
    }
    if !params.iter().map(|p| &p.asset_info).all_unique() {
        return Err(ContractError::DoublingAssets {});
    }
    Ok(())
}
