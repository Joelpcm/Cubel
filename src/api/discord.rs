//! The settings of the bot of Discord.

use crate::{
    access::ALL,
    accounts::Accounts,
    connect::{Code, Context, Error, Result, Service},
    discord::Discord,
    packs::outside,
    proto::*,
    rpc::{ActionType, ResourceType, discord_service as call},
};
use axum::Router;
use std::sync::Arc;

struct Api(Arc<Discord>);

pub fn router(accounts: &Arc<Accounts>, bot: &Arc<Discord>) -> Router {
    Service::new(accounts, Api(bot.clone()))
        .method(call::GetDiscord, Api::get)
        .method(call::UpdateDiscord, Api::update)
        .method(call::ListDiscordPlaces, Api::places)
        .router()
}

impl Api {
    async fn get(self: Arc<Self>, _: Context, _: GetDiscordRequest) -> Result<GetDiscordResponse> {
        let state = self.0.state();
        Ok(GetDiscordResponse {
            settings: Some(self.0.show()),
            state: state.state as i32,
            problem: state.problem,
            invite_url: state.bot.invite(),
            bot_name: state.bot.name,
        })
    }

    async fn update(self: Arc<Self>, cx: Context, request: UpdateDiscordRequest) -> Result<UpdateDiscordResponse> {
        let new = request.settings.ok_or_else(|| Error::new(Code::InvalidArgument, "there are no settings"))?;
        // Who administers that Discord can do all this through the bot.
        let access = &cx.caller()?.access;
        let mut needed = Vec::new();
        if new.enabled {
            needed.push(ActionType::Read);
            if new.chat {
                needed.push(ActionType::Command);
            }
            if new.control {
                needed.extend([ActionType::Command, ActionType::Start, ActionType::Stop, ActionType::Restart]);
            }
        }
        if !needed.into_iter().all(|action| access.allows(ResourceType::Servers, action, ALL)) {
            return Err(Error::new(
                Code::PermissionDenied,
                "the bot would do in the servers things that you are not allowed to do",
            ));
        }
        Ok(UpdateDiscordResponse { settings: Some(self.0.keep(new)?) })
    }

    async fn places(
        self: Arc<Self>,
        _: Context,
        request: ListDiscordPlacesRequest,
    ) -> Result<ListDiscordPlacesResponse> {
        let (bot, guilds, channels) = self.0.places(&request.token, &request.guild_id).await.map_err(outside)?;
        Ok(ListDiscordPlacesResponse { guilds, channels, invite_url: bot.invite(), bot_name: bot.name })
    }
}
