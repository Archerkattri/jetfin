use jellyfin_api::{BaseItemDto, JellyfinClient, Session};

pub(crate) fn is_filler(title: &str) -> bool {
    let Some((prefix, rest)) = title.trim_start().split_once(']') else {
        return false;
    };
    (prefix.eq_ignore_ascii_case("[F") || prefix.eq_ignore_ascii_case("[Filler"))
        && !rest.trim_start().starts_with("[C/F]")
}

// Follow the server's order across seasons, with no extra requests on ordinary episodes.
// A bad response or a cycle must never start a known filler episode or stall the worker.
pub(super) async fn neighbor(
    client: &JellyfinClient,
    session: &Session,
    series: &str,
    mut candidate: Option<BaseItemDto>,
    forward: bool,
) -> Option<BaseItemDto> {
    tokio::time::timeout(std::time::Duration::from_secs(6), async {
        let mut seen = std::collections::HashSet::new();
        loop {
            let item = candidate.take()?;
            if !is_filler(&item.name) {
                return Some(item);
            }
            if seen.len() >= 64 || !seen.insert(item.id.clone()) {
                return None;
            }
            let pair = client
                .adjacent_episodes(session, series, &item.id)
                .await
                .ok()?;
            candidate = if forward { pair.next } else { pair.previous };
        }
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_pure_filler_is_excluded() {
        for title in ["[F] Beach", " [filler] Town", "[F]23"] {
            assert!(is_filler(title))
        }
        for title in [
            "[C/F] Mixed",
            "[F] [C/F] Mixed",
            "Filler?",
            "A [F] note",
            "[Final] Fight",
            "",
        ] {
            assert!(!is_filler(title))
        }
    }
}
