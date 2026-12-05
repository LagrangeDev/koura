use koura_proto::service::v2::{IndexNode, MsgInfo, Ntv2RichMediaResp};
use prost::Message;

pub(crate) fn parse_download_url(download_resp: Ntv2RichMediaResp) -> anyhow::Result<String> {
    let download = download_resp
        .download
        .ok_or_else(|| anyhow::anyhow!("download is empty"))?;

    let download_info = download
        .info
        .as_ref() // 如果后面还要用 download，这里用引用
        .ok_or_else(|| anyhow::anyhow!("download info is empty"))?;
    Ok(format!(
        "https://{domain}{path}{param}",
        domain = download_info.domain(),
        path = download_info.url_path(),
        param = download.r_key_param()
    ))
}

pub(crate) fn extract_index_node(
    opaque: Option<&[u8]>,
    index: usize,
) -> anyhow::Result<IndexNode> {
    let bytes = opaque.ok_or_else(|| anyhow::anyhow!("missing opaque msg_info payload"))?;
    let msg_info = MsgInfo::decode(bytes)?;
    msg_info
        .msg_info_body
        .into_iter()
        .nth(index)
        .ok_or_else(|| anyhow::anyhow!("Missing msg_info_body at index {index}"))?
        .index
        .ok_or_else(|| anyhow::anyhow!("Message info index is empty"))
}

#[cfg(test)]
mod tests {
    use koura_proto::service::v2::MsgInfoBody;

    use super::*;

    #[test]
    fn extract_index_node_decodes_opaque_and_checks_bounds() {
        assert!(extract_index_node(None, 0).is_err());

        let msg_info = MsgInfo {
            msg_info_body: vec![MsgInfoBody {
                index: Some(IndexNode {
                    file_uuid: Some("uuid-123".to_string()),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let encoded = msg_info.encode_to_vec();

        let node = extract_index_node(Some(&encoded), 0).unwrap();
        assert_eq!(node.file_uuid.as_deref(), Some("uuid-123"));
        assert!(extract_index_node(Some(&encoded), 1).is_err());
    }
}
