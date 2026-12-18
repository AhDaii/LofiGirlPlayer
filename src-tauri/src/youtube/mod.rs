pub mod discovery;
pub mod resolver;

use crate::config::CustomChannelConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub id: String,
    pub video_id: Option<String>,
    pub direct_url: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub short_tag: String,
    pub thumbnail_url: Option<String>,
    pub watching_text: Option<String>,
    pub watching_count: u64,
    pub tint: String,
    pub tint_soft: String,
    pub tint_ring: String,
    pub art_kind: String,
    pub is_custom: bool,
    pub is_live: bool,
}

#[derive(Debug, Clone)]
pub struct ChannelTheme {
    pub short_tag: &'static str,
    pub tint: &'static str,
    pub tint_soft: &'static str,
    pub tint_ring: &'static str,
    pub art_kind: &'static str,
}

/// Classify a Lofi Girl stream title into a cohesive ambient theme palette & short tag.
pub fn classify_theme(title: &str) -> ChannelTheme {
    let lower = title.to_lowercase();

    if lower.contains("synthwave") || lower.contains("synth") || lower.contains("cyber") || lower.contains("space") {
        ChannelTheme {
            short_tag: "SYNTH",
            tint: "#c084fc",
            tint_soft: "rgba(192, 132, 252, 0.28)",
            tint_ring: "rgba(192, 132, 252, 0.48)",
            art_kind: "synth",
        }
    } else if lower.contains("sleep") || lower.contains("dream") || lower.contains("night") || lower.contains("rain") || lower.contains("sad") {
        ChannelTheme {
            short_tag: if lower.contains("rain") || lower.contains("sad") { "RAIN" } else { "SLEEP" },
            tint: "#60a5fa",
            tint_soft: "rgba(96, 165, 250, 0.28)",
            tint_ring: "rgba(96, 165, 250, 0.48)",
            art_kind: "sleep",
        }
    } else if lower.contains("asian") || lower.contains("japan") || lower.contains("sakura") || lower.contains("rose") || lower.contains("jazz") {
        ChannelTheme {
            short_tag: if lower.contains("jazz") { "JAZZ" } else { "ASIAN" },
            tint: "#fb7185",
            tint_soft: "rgba(251, 113, 133, 0.26)",
            tint_ring: "rgba(251, 113, 133, 0.46)",
            art_kind: "asian",
        }
    } else if lower.contains("dark") || lower.contains("medieval") || lower.contains("forest") || lower.contains("halloween") {
        ChannelTheme {
            short_tag: if lower.contains("medieval") { "MEDVL" } else { "DARK" },
            tint: "#34d399",
            tint_soft: "rgba(52, 211, 153, 0.24)",
            tint_ring: "rgba(52, 211, 153, 0.45)",
            art_kind: "dark",
        }
    } else if lower.contains("christmas") || lower.contains("winter") || lower.contains("snow") {
        ChannelTheme {
            short_tag: "XMAS",
            tint: "#f87171",
            tint_soft: "rgba(248, 113, 113, 0.26)",
            tint_ring: "rgba(248, 113, 113, 0.46)",
            art_kind: "warm",
        }
    } else if lower.contains("piano") || lower.contains("classical") || lower.contains("guitar") {
        ChannelTheme {
            short_tag: if lower.contains("piano") {
                "PIANO"
            } else if lower.contains("guitar") {
                "GUITAR"
            } else {
                "CLASS"
            },
            tint: "#fbbf24",
            tint_soft: "rgba(251, 191, 36, 0.25)",
            tint_ring: "rgba(251, 191, 36, 0.45)",
            art_kind: "study",
        }
    } else if lower.contains("house") || lower.contains("summer") || lower.contains("vibe") {
        ChannelTheme {
            short_tag: if lower.contains("house") { "HOUSE" } else { "VIBE" },
            tint: "#fb923c",
            tint_soft: "rgba(251, 146, 60, 0.27)",
            tint_ring: "rgba(251, 146, 60, 0.46)",
            art_kind: "warm",
        }
    } else if lower.contains("fire") || lower.contains("cozy") || lower.contains("pomodoro") || lower.contains("study") {
        ChannelTheme {
            short_tag: if lower.contains("fire") { "COZY" } else { "STUDY" },
            tint: "#f59e0b",
            tint_soft: "rgba(245, 158, 11, 0.26)",
            tint_ring: "rgba(245, 158, 11, 0.45)",
            art_kind: "study",
        }
    } else {
        ChannelTheme {
            short_tag: "LOFI",
            tint: "#f59e0b",
            tint_soft: "rgba(245, 158, 11, 0.26)",
            tint_ring: "rgba(245, 158, 11, 0.45)",
            art_kind: "study",
        }
    }
}

/// Convert hex color "#rrggbb" into soft/ring rgba strings.
pub fn tint_variants(hex: &str) -> (String, String, String) {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return (
                format!("#{clean}"),
                format!("rgba({r}, {g}, {b}, 0.26)"),
                format!("rgba({r}, {g}, {b}, 0.46)"),
            );
        }
    }
    (
        "#f59e0b".into(),
        "rgba(245, 158, 11, 0.26)".into(),
        "rgba(245, 158, 11, 0.45)".into(),
    )
}

/// Cleanly split a YouTube Lofi Girl title into main title + subtitle.
pub fn split_title_subtitle(raw_title: &str) -> (String, String) {
    let trimmed = raw_title.trim();
    // Try splitting around common separators or emojis like " - ", " | ", or iconic Lofi Girl emojis
    for sep in [" - ", " | ", " — ", " · "] {
        if let Some((left, right)) = trimmed.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty() && !r.is_empty() {
                return (l.to_string(), r.to_string());
            }
        }
    }

    // Lofi Girl commonly formats titles as "lofi hip hop radio 📚 beats to relax/study to"
    let mut split_idx = None;
    for (idx, ch) in trimmed.char_indices() {
        if (ch as u32) >= 0x2600 && idx > 3 {
            split_idx = Some((idx, ch.len_utf8()));
            break;
        }
    }
    if let Some((idx, len)) = split_idx {
        let left = trimmed[..idx].trim();
        let right = trimmed[idx + len..].trim().trim_start_matches('\u{fe0f}').trim();
        if !left.is_empty() && !right.is_empty() {
            return (left.to_string(), right.to_string());
        }
    }

    (trimmed.to_string(), "Lofi Girl Live".to_string())
}

/// Extract a YouTube 11-char video ID from a URL or raw ID string.
pub fn extract_youtube_video_id(input: &str) -> Option<String> {
    let s = input.trim();
    if s.len() == 11
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Some(s.to_string());
    }

    // Match watch?v=XXXXXXXXXXX
    if let Some(pos) = s.find("v=") {
        let rest = &s[pos + 2..];
        let cand: String = rest.chars().take(11).collect();
        if is_valid_video_id(&cand) {
            return Some(cand);
        }
    }

    // Match youtu.be/XXXXXXXXXXX or youtube.com/live/XXXXXXXXXXX or youtube.com/embed/XXXXXXXXXXX
    for marker in ["youtu.be/", "/live/", "/embed/", "/shorts/"] {
        if let Some(pos) = s.find(marker) {
            let rest = &s[pos + marker.len()..];
            let cand: String = rest.chars().take(11).collect();
            if is_valid_video_id(&cand) {
                return Some(cand);
            }
        }
    }

    None
}

fn is_valid_video_id(s: &str) -> bool {
    s.len() == 11
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Convert a user-configured custom channel into a playable Channel model.
pub fn channel_from_custom(cfg: &CustomChannelConfig) -> Channel {
    let theme = classify_theme(&cfg.title);
    let (tint, tint_soft, tint_ring) = match &cfg.tint {
        Some(hex) if !hex.trim().is_empty() => tint_variants(hex),
        _ => (
            theme.tint.to_string(),
            theme.tint_soft.to_string(),
            theme.tint_ring.to_string(),
        ),
    };

    if let Some(vid) = extract_youtube_video_id(&cfg.source) {
        Channel {
            id: cfg.id.clone(),
            video_id: Some(vid.clone()),
            direct_url: None,
            title: cfg.title.clone(),
            subtitle: "Custom YouTube Live".to_string(),
            short_tag: "CUSTOM".to_string(),
            thumbnail_url: Some(format!("https://i.ytimg.com/vi/{vid}/mqdefault.jpg")),
            watching_text: None,
            watching_count: 0,
            tint,
            tint_soft,
            tint_ring,
            art_kind: theme.art_kind.to_string(),
            is_custom: true,
            is_live: true,
        }
    } else {
        Channel {
            id: cfg.id.clone(),
            video_id: None,
            direct_url: Some(cfg.source.trim().to_string()),
            title: cfg.title.clone(),
            subtitle: "Custom Audio Stream".to_string(),
            short_tag: "STREAM".to_string(),
            thumbnail_url: None,
            watching_text: None,
            watching_count: 0,
            tint,
            tint_soft,
            tint_ring,
            art_kind: theme.art_kind.to_string(),
            is_custom: true,
            is_live: true,
        }
    }
}

/// Curated fallback list of Lofi Girl 24/7 channels (automatically refreshed from @LofiGirl/streams).
pub fn builtin_fallback_channels() -> Vec<Channel> {
    let presets = [
        ("rFZHOHl-L8A", "lofi hip hop radio 📚 beats to relax/study to"),
        ("4xDzrJKXOOY", "synthwave radio 🌌 beats to chill/game to"),
        ("JD-kMIpDfnY", "lofi hip hop radio 💤 beats to sleep/chill to"),
        ("VAlMDl00mYY", "sleep lofi radio 🌌 relaxing music to sleep/dream to"),
        ("E2vONfzoyRI", "jazz lofi radio 🎷 beats to chill/study to"),
        ("1Tl2FtV06qo", "asian lofi radio ⛩️ beats to relax/study to"),
        ("S_MOd40zlYU", "dark ambient radio 🌃 music to escape/dream to"),
        ("N0snMcR6aaA", "relaxing piano radio 🎹 calm music to focus to"),
        ("CwPCy1GLS38", "sad lofi radio ☔ beats for rainy days"),
        ("3PFJ9SETS4M", "lofi house radio 🌅 lounge music to vibe/chill to"),
    ];

    presets
        .into_iter()
        .map(|(vid, raw_title)| {
            let (title, subtitle) = split_title_subtitle(raw_title);
            let theme = classify_theme(raw_title);
            Channel {
                id: vid.to_string(),
                video_id: Some(vid.to_string()),
                direct_url: None,
                title,
                subtitle,
                short_tag: theme.short_tag.to_string(),
                thumbnail_url: Some(format!("https://i.ytimg.com/vi/{vid}/mqdefault.jpg")),
                watching_text: None,
                watching_count: 0,
                tint: theme.tint.to_string(),
                tint_soft: theme.tint_soft.to_string(),
                tint_ring: theme.tint_ring.to_string(),
                art_kind: theme.art_kind.to_string(),
                is_custom: false,
                is_live: true,
            }
        })
        .collect()
}
