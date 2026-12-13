use astroport::pair::{InstantiateMsg, MigrateMsg, QueryMsg};
use astroport_pair_lsd::msg::ExecuteMsg;
use cosmwasm_schema::write_api;

fn main() {
    write_api! {
        instantiate: InstantiateMsg,
        query: QueryMsg,
        execute: ExecuteMsg,
        migrate: MigrateMsg,
    }
}
