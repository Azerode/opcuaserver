//! Discovery service set (Part 4 §5.4): GetEndpoints, FindServers.

use super::{begin, decode_err, Ctx, RequestHeader, SResult};
use crate::codec::{Reader, Writer};
use crate::server::TRANSPORT_PROFILE_BINARY;
use crate::types::ids;

pub(super) fn get_endpoints(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let _url = r.str().map_err(decode_err)?;
    r.skip_string_array().map_err(decode_err)?;
    let profiles = r.array(4, |r| r.str()).map_err(decode_err)?;
    begin(w, ids::GET_ENDPOINTS_RESPONSE, h);
    let any = profiles.is_empty();
    ctx.server.write_endpoints(
        w,
        [
            any || profiles.contains(&Some(TRANSPORT_PROFILE_BINARY)),
            any || profiles.contains(&Some(crate::https::TRANSPORT_PROFILE_HTTPS)),
            any || profiles.contains(&Some(crate::https::TRANSPORT_PROFILE_HTTPS_JSON)),
        ],
    );
    Ok(())
}

pub(super) fn find_servers(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let _url = r.str().map_err(decode_err)?;
    r.skip_string_array().map_err(decode_err)?;
    let uris = r.array(4, |r| r.str()).map_err(decode_err)?;
    begin(w, ids::FIND_SERVERS_RESPONSE, h);
    let own = ctx.server.store.info().application_uri.as_str();
    if uris.is_empty() || uris.contains(&Some(own)) {
        w.raw(ctx.server.application_encoded());
    } else {
        w.empty_array();
    }
    Ok(())
}
