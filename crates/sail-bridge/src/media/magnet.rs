//! Magnet links the owner pastes into Get.
//!
//! Only `magnet:` URIs with a BitTorrent v1 info hash (`xt=urn:btih:`) are accepted. The
//! hash is normalised to the 40-character lowercase hex qBittorrent reports, so the new
//! download's id matches the torrent list. The display name (`dn=`) is optional.
use crate::media::MediaError;

/// The longest magnet SAIL accepts; real ones with many trackers stay well under this.
const MAX_LEN: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Magnet {
    /// The trimmed link as pasted, sent to qBittorrent unchanged.
    pub uri: String,
    /// Info hash, 40 lowercase hex characters.
    pub hash: String,
    /// `dn=` when the link carries one.
    pub name: Option<String>,
}

pub fn parse_magnet(input: &str) -> Result<Magnet, MediaError> {
    let uri = input.trim();
    let invalid = || MediaError::BadRequest("That is not a valid magnet link.".into());
    if uri.len() > MAX_LEN || uri.chars().any(char::is_control) {
        return Err(invalid());
    }
    let query = uri
        .get(..8)
        .filter(|scheme| scheme.eq_ignore_ascii_case("magnet:?"))
        .map(|_| &uri[8..])
        .ok_or_else(invalid)?;

    let mut hash = None;
    let mut name = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "xt" if hash.is_none() => {
                if let Some(raw) = strip_prefix_ignore_case(&value, "urn:btih:") {
                    hash = Some(normalise_hash(raw).ok_or_else(invalid)?);
                }
            }
            "dn" if name.is_none() => {
                let value = value.trim();
                if !value.is_empty() {
                    name = Some(value.chars().take(300).collect());
                }
            }
            _ => {}
        }
    }
    let hash = hash.ok_or_else(|| {
        MediaError::BadRequest("That magnet link has no BitTorrent info hash.".into())
    })?;
    Ok(Magnet {
        uri: uri.to_owned(),
        hash,
        name,
    })
}

fn strip_prefix_ignore_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

/// 40 hex characters, or 32 base32 characters (RFC 4648, no padding) → lowercase hex.
fn normalise_hash(raw: &str) -> Option<String> {
    if raw.len() == 40 && raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(raw.to_ascii_lowercase());
    }
    if raw.len() != 32 {
        return None;
    }
    let mut bits: u64 = 0;
    let mut count = 0;
    let mut bytes = Vec::with_capacity(20);
    for c in raw.chars() {
        let value = match c.to_ascii_uppercase() {
            letter @ 'A'..='Z' => letter as u64 - 'A' as u64,
            digit @ '2'..='7' => digit as u64 - '2' as u64 + 26,
            _ => return None,
        };
        bits = (bits << 5) | value;
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    (bytes.len() == 20).then(|| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::parse_magnet;

    const HEX: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn accepts_hex_and_reads_the_display_name() {
        let magnet = parse_magnet(&format!(
            "  magnet:?xt=urn:btih:{}&dn=Big+Buck+Bunny%202008&tr=udp%3A%2F%2Ftracker.example%3A1337  ",
            HEX.to_uppercase()
        ))
        .unwrap();
        assert_eq!(magnet.hash, HEX);
        assert_eq!(magnet.name.as_deref(), Some("Big Buck Bunny 2008"));
        assert!(magnet.uri.starts_with("magnet:?xt="));
        assert!(!magnet.uri.ends_with(' '));
    }

    #[test]
    fn converts_base32_hashes_to_hex() {
        // base32 of the 20 bytes 0x01 0x23 … 0x67 above.
        let magnet = parse_magnet("magnet:?xt=urn:btih:AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH").unwrap();
        assert_eq!(magnet.hash, HEX);
        assert_eq!(magnet.name, None);
    }

    #[test]
    fn rejects_anything_else() {
        for bad in [
            "",
            "https://example.com/file.torrent",
            "magnet:?dn=no-hash",
            "magnet:?xt=urn:btih:1234",
            "magnet:?xt=urn:btih:zzzz456789abcdef0123456789abcdef01234567",
            "magnet:?xt=urn:btmh:1220aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567\n&dn=x",
        ] {
            assert!(parse_magnet(bad).is_err(), "{bad:?}");
        }
        assert!(
            parse_magnet(&format!(
                "magnet:?xt=urn:btih:{HEX}&dn={}",
                "a".repeat(9000)
            ))
            .is_err()
        );
    }
}
