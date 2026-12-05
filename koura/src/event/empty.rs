use koura_macros::push_handler;

use crate::{
    event::{EventContext, PushHandler, SessionExpired},
    service::{PacketEnv, packet::sso_packet::SsoPacket},
};

#[derive(Debug, Clone)]
#[push_handler("")]
pub(crate) struct EmptyEvent {}

impl PushHandler for EmptyEvent {
    fn handle(
        packet: &SsoPacket,
        ctx: &EventContext,
        _env: &PacketEnv<'_>,
    ) -> anyhow::Result<()> {
        #[allow(clippy::single_match)]
        match packet.ret_code {
            -10001 => ctx.emit(SessionExpired {
                msg: packet.extra.clone(),
            }),
            _ => {}
        }
        Ok(())
    }
}
