use crate::youtube::{classify_theme, split_title_subtitle, Channel};
use serde_json::Value;

const LOFIGIRL_STREAMS_URL: &str = "https://www.youtube.com/@LofiGirl/streams";
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

/// Fetch and parse currently live streams from https://www.youtube.com/@LofiGirl/streams.
/// Supports both modern YouTube `lockupViewModel` and legacy `videoRenderer` schemas.
pub async fn fetch_lofigirl_live_channels(client: &reqwest::Client) -> Result<Vec<Channel>, String> {
    let resp = client
        .get(LOFIGIRL_STREAMS_URL)
        .timeout(std::time::Duration::from_secs(12))
        .header("User-Agent", BROWSER_UA)
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("Cookie", "CONSENT=YES+cb.20240101-01-p0.en+FX+999")
        .send()
        .await
        .map_err(|e| format!("无法连接 YouTube @LofiGirl 频道页: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("YouTube 返回异常状态码: {}", resp.status()));
    }

    let html = resp
        .text()
        .await
        .map_err(|e| format!("读取频道页内容失败: {e}"))?;

    let json_str = extract_yt_initial_data(&html)
        .ok_or_else(|| "未能在频道页中找到 ytInitialData（可能遭遇地区拦截或结构变动）".to_string())?;

    let root: Value = serde_json::from_str(json_str)
        .map_err(|e| format!("解析 ytInitialData JSON 失败: {e}"))?;

    let mut channels = parse_streams_from_initial_data(&root);

    // Sort by live watching count descending so flagship streams stay on top
    channels.sort_by(|a, b| b.watching_count.cmp(&a.watching_count));

    if channels.is_empty() {
        return Err("未能从 @LofiGirl/streams 解析出正在直播的频道".to_string());
    }

    Ok(channels)
}

fn extract_yt_initial_data(html: &str) -> Option<&str> {
    let markers = [
        "var ytInitialData = ",
        "window[\"ytInitialData\"] = ",
        "ytInitialData = ",
    ];

    for marker in markers {
        if let Some(start_pos) = html.find(marker) {
            let after = &html[start_pos + marker.len()..];
            if let Some(json_slice) = extract_balanced_json_object(after) {
                return Some(json_slice);
            }
        }
    }
    None
}

/// Extract a balanced top-level JSON `{ ... }` slice safely without regex backtracking.
pub fn extract_balanced_json_object(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let start = bytes.iter().position(|&b| b == b'{')?;
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;

    for (i, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }

        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&input[start..start + i + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_streams_from_initial_data(root: &Value) -> Vec<Channel> {
    let mut out = Vec::new();
    let Some(tabs) = root
        .pointer("/contents/twoColumnBrowseResultsRenderer/tabs")
        .and_then(|v| v.as_array())
    else {
        return out;
    };

    // Find selected tab (Streams) or fallback to any tab having richGridRenderer
    let selected_tab = tabs
        .iter()
        .find(|t| {
            t.pointer("/tabRenderer/selected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        })
        .or_else(|| {
            tabs.iter()
                .find(|t| t.pointer("/tabRenderer/content/richGridRenderer").is_some())
        });

    let Some(items) = selected_tab
        .and_then(|t| t.pointer("/tabRenderer/content/richGridRenderer/contents"))
        .and_then(|v| v.as_array())
    else {
        return out;
    };

    for item in items {
        let Some(content) = item.pointer("/richItemRenderer/content") else {
            continue;
        };

        if let Some(lockup) = content.get("lockupViewModel") {
            if let Some(ch) = parse_lockup_view_model(lockup) {
                out.push(ch);
            }
        } else if let Some(video) = content.get("videoRenderer") {
            if let Some(ch) = parse_video_renderer(video) {
                out.push(ch);
            }
        }
    }

    out
}

fn parse_lockup_view_model(lockup: &Value) -> Option<Channel> {
    let video_id = lockup.get("contentId")?.as_str()?.trim();
    if video_id.len() != 11 {
        return None;
    }

    // Check LIVE overlay / badge anywhere in thumbnail overlays
    let overlays_str = lockup
        .pointer("/contentImage/thumbnailViewModel/overlays")
        .map(|v| v.to_string())
        .unwrap_or_default();

    let is_live = overlays_str.contains("\"LIVE\"")
        || overlays_str.contains("BADGE_STYLE_TYPE_LIVE_NOW")
        || overlays_str.contains("THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE");

    if !is_live {
        return None;
    }

    let raw_title = lockup
        .pointer("/metadata/lockupMetadataViewModel/title/content")
        .and_then(|v| v.as_str())
        .unwrap_or("Lofi Girl Radio");

    // Extract "16K watching" style text from metadata rows
    let watching_text = lockup
        .pointer("/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows")
        .and_then(|v| v.as_array())
        .and_then(|rows| {
            rows.iter()
                .flat_map(|r| {
                    r.get("metadataParts")
                        .and_then(|p| p.as_array())
                        .into_iter()
                        .flatten()
                })
                .filter_map(|part| part.pointer("/text/content").and_then(|v| v.as_str()))
                .find(|txt| txt.to_lowercase().contains("watching"))
                .map(|s| s.to_string())
        });

    let watching_count = watching_text
        .as_deref()
        .map(parse_watching_count)
        .unwrap_or(0);

    let compact_watch = watching_text
        .as_deref()
        .and_then(|s| s.split_whitespace().next())
        .map(|s| s.to_string());

    let (title, subtitle) = split_title_subtitle(raw_title);
    let theme = classify_theme(raw_title);

    Some(Channel {
        id: video_id.to_string(),
        video_id: Some(video_id.to_string()),
        direct_url: None,
        title,
        subtitle,
        short_tag: theme.short_tag.to_string(),
        thumbnail_url: Some(format!("https://i.ytimg.com/vi/{video_id}/mqdefault.jpg")),
        watching_text: compact_watch,
        watching_count,
        tint: theme.tint.to_string(),
        tint_soft: theme.tint_soft.to_string(),
        tint_ring: theme.tint_ring.to_string(),
        art_kind: theme.art_kind.to_string(),
        is_custom: false,
        is_live: true,
    })
}

fn parse_video_renderer(video: &Value) -> Option<Channel> {
    let video_id = video.get("videoId")?.as_str()?.trim();
    if video_id.len() != 11 {
        return None;
    }

    let mut is_live = false;
    if let Some(badges) = video.get("badges").and_then(|v| v.as_array()) {
        for b in badges {
            if b.pointer("/metadataBadgeRenderer/style")
                .and_then(|v| v.as_str())
                == Some("BADGE_STYLE_TYPE_LIVE_NOW")
            {
                is_live = true;
            }
        }
    }
    if let Some(overlays) = video.get("thumbnailOverlays").and_then(|v| v.as_array()) {
        for o in overlays {
            if o.pointer("/thumbnailOverlayTimeStatusRenderer/style")
                .and_then(|v| v.as_str())
                == Some("LIVE")
            {
                is_live = true;
            }
        }
    }
    if !is_live {
        return None;
    }

    let raw_title = video
        .pointer("/title/runs")
        .and_then(|v| v.as_array())
        .map(|runs| {
            runs.iter()
                .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
                .collect::<String>()
        })
        .unwrap_or_else(|| "Lofi Girl Radio".to_string());

    let watching_raw = video
        .pointer("/viewCountText/runs")
        .and_then(|v| v.as_array())
        .map(|runs| {
            runs.iter()
                .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
                .collect::<String>()
        })
        .or_else(|| {
            video
                .pointer("/viewCountText/simpleText")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });

    let watching_count = watching_raw
        .as_deref()
        .map(parse_watching_count)
        .unwrap_or(0);
    let compact_watch = watching_raw
        .as_deref()
        .and_then(|s| s.split_whitespace().next())
        .map(|s| s.to_string());

    let (title, subtitle) = split_title_subtitle(&raw_title);
    let theme = classify_theme(&raw_title);

    Some(Channel {
        id: video_id.to_string(),
        video_id: Some(video_id.to_string()),
        direct_url: None,
        title,
        subtitle,
        short_tag: theme.short_tag.to_string(),
        thumbnail_url: Some(format!("https://i.ytimg.com/vi/{video_id}/mqdefault.jpg")),
        watching_text: compact_watch,
        watching_count,
        tint: theme.tint.to_string(),
        tint_soft: theme.tint_soft.to_string(),
        tint_ring: theme.tint_ring.to_string(),
        art_kind: theme.art_kind.to_string(),
        is_custom: false,
        is_live: true,
    })
}

fn parse_watching_count(text: &str) -> u64 {
    let token = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .replace(',', "");
    if token.is_empty() {
        return 0;
    }
    let upper = token.to_uppercase();
    if let Some(num_str) = upper.strip_suffix('K') {
        num_str
            .parse::<f64>()
            .map(|n| (n * 1_000.0) as u64)
            .unwrap_or(0)
    } else if let Some(num_str) = upper.strip_suffix('M') {
        num_str
            .parse::<f64>()
            .map(|n| (n * 1_000_000.0) as u64)
            .unwrap_or(0)
    } else {
        upper.parse::<u64>().unwrap_or(0)
    }
}
