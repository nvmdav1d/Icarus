use steam::steam_vent::{Connection, ConnectionTrait, ServerList};
use steam_vent_proto::steammessages_cloud_steamclient::CCloud_GetAppFileChangelist_Request;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    for a in std::env::args().skip(1) {
        let id: u32 = a.parse()?;
        let r = conn
            .service_method(CCloud_GetAppFileChangelist_Request {
                appid: Some(id),
                synced_change_number: Some(0),
                ..Default::default()
            })
            .await?;
        println!(
            "{id}: {} files, prefixes {:?}, delta {}",
            r.files.len(),
            r.path_prefixes,
            r.is_only_delta()
        );
        for f in r.files.iter().take(3) {
            println!(
                "   {:?} size {} prefix_idx {} persist {:?}",
                f.file_name(),
                f.raw_file_size(),
                f.path_prefix_index(),
                f.persist_state.map(|p| p.value())
            );
        }
    }
    Ok(())
}
