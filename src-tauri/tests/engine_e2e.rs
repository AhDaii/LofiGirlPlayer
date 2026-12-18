use lofi_girl_player_lib::audio::output::CubicResampler;
use lofi_girl_player_lib::config::{
    build_http_client, AppConfig, AudioQuality, ProxyMode, YtdlpProxy,
};
use lofi_girl_player_lib::youtube::discovery::{
    extract_balanced_json_object, fetch_lofigirl_live_channels,
};
use lofi_girl_player_lib::youtube::resolver::{
    resolve_channel_stream, ResolveStrategy, ResolvedStream, StreamKind, StreamResolverCache,
};
use lofi_girl_player_lib::youtube::{
    classify_theme, extract_youtube_video_id, split_title_subtitle, tint_variants,
};
use std::io::Cursor;
use std::time::{Duration, Instant};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::default::formats::IsoMp4Reader;

#[test]
fn test_url_and_title_helpers() {
    assert_eq!(
        extract_youtube_video_id("https://www.youtube.com/watch?v=rFZHOHl-L8A&feature=share"),
        Some("rFZHOHl-L8A".to_string())
    );
    assert_eq!(
        extract_youtube_video_id("https://youtu.be/4xDzrJKXOOY"),
        Some("4xDzrJKXOOY".to_string())
    );
    assert_eq!(
        extract_youtube_video_id("https://www.youtube.com/live/VAlMDl00mYY"),
        Some("VAlMDl00mYY".to_string())
    );
    assert_eq!(
        extract_youtube_video_id("S_MOd40zlYU"),
        Some("S_MOd40zlYU".to_string())
    );
    assert_eq!(
        extract_youtube_video_id("https://stream.example.com/radio.m3u8"),
        None
    );

    let (title, sub) = split_title_subtitle("lofi hip hop radio 📚 beats to relax/study to");
    assert_eq!(title, "lofi hip hop radio");
    assert_eq!(sub, "beats to relax/study to");

    assert_eq!(classify_theme("synthwave radio").short_tag, "SYNTH");
    assert_eq!(classify_theme("asian lofi radio").short_tag, "ASIAN");

    let (hex, soft, ring) = tint_variants("#c084fc");
    assert_eq!(hex, "#c084fc");
    assert!(soft.contains("192, 132, 252"));
    assert!(ring.contains("192, 132, 252"));
}

#[test]
fn test_extract_balanced_json_object() {
    let raw = r#"prefix {"a": {"nested": "brace } in string"}, "b": 42}; trailing"#;
    let extracted = extract_balanced_json_object(raw).expect("should extract valid JSON");
    let v: serde_json::Value = serde_json::from_str(extracted).expect("valid JSON");
    assert_eq!(v["a"]["nested"], "brace } in string");
    assert_eq!(v["b"], 42);
}

#[test]
fn test_config_roundtrip_and_ytdlp_proxy() {
    let mut path = std::env::temp_dir();
    path.push(format!("lofi-girl-test-config-{}.json", std::process::id()));

    let mut cfg = AppConfig::default();
    cfg.volume = 0.45;
    cfg.auto_play_on_start = true;
    cfg.auto_check_updates = true;
    cfg.auto_download_updates = true;
    cfg.proxy_mode = ProxyMode::None;
    assert!(matches!(cfg.ytdlp_proxy(), YtdlpProxy::Disable));

    cfg.save(&path).expect("save config");
    let loaded = AppConfig::load(&path);
    assert!((loaded.volume - 0.45).abs() < 1e-4);
    assert!(loaded.auto_play_on_start);
    assert!(loaded.auto_check_updates);
    assert!(loaded.auto_download_updates);
    assert_eq!(loaded.proxy_mode, ProxyMode::None);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn test_resolver_cache_generation_invalidation() {
    let cache = StreamResolverCache::default();
    let gen0 = cache.current_generation();
    let sample = ResolvedStream {
        kind: StreamKind::Progressive {
            url: "https://example.com/audio.mp3".into(),
        },
        strategy: ResolveStrategy::AndroidVr,
        user_agent: "test".into(),
        bitrate_kbps: 144,
        codec_label: "AAC".into(),
        resolved_at: Instant::now(),
        expires_in: Duration::from_secs(3600),
    };

    cache.insert_if_gen("ch1".into(), sample.clone(), gen0).await;
    assert!(cache.get_fresh("ch1").await.is_some());

    // Clearing bumps settings generation; stale inserts with old gen must be dropped
    cache.clear().await;
    assert!(cache.get_fresh("ch1").await.is_none());
    cache.insert_if_gen("ch1".into(), sample, gen0).await;
    assert!(cache.get_fresh("ch1").await.is_none());
}

#[cfg(target_os = "windows")]
#[test]
fn test_windows_smtc_media_controls_start_and_update() {
    use lofi_girl_player_lib::system::media_controls::{MediaCommand, MediaControlsController};
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<MediaCommand>();
    let Some(mc) = MediaControlsController::start(tx) else {
        if std::env::var("CI").is_ok() {
            return; // Headless Windows Server CI runner may not run desktop SMTC service
        }
        panic!("Windows SMTC MediaControlsController must initialize with COM STA + top-level HWND");
    };
    mc.update_metadata(
        "lofi hip hop radio".to_string(),
        "beats to relax/study to".to_string(),
        None,
    );
    mc.update_playback(true, false);
    std::thread::sleep(std::time::Duration::from_millis(120));
    mc.update_playback(false, false);
    drop(mc);
}

#[test]
fn test_cubic_resampler_44100_to_48000() {
    let mut resampler = CubicResampler::new(44_100, 48_000, 2);
    let in_frames = 4410; // 100ms @ 44.1kHz
    let mut input = Vec::with_capacity(in_frames * 2);
    for i in 0..in_frames {
        let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 44_100.0).sin() * 0.6;
        input.push(s);
        input.push(-s);
    }

    let mut out = Vec::new();
    resampler.process(&input, &mut out);
    let out_frames = out.len() / 2;

    assert!(
        (4780..=4820).contains(&out_frames),
        "Unexpected resampled frame count: {out_frames}"
    );
    assert!(out.iter().all(|v| v.is_finite() && *v >= -1.0 && *v <= 1.0));
}

#[tokio::test]
#[ignore = "requires live YouTube network access (run with: cargo test -- --ignored --nocapture)"]
async fn test_live_lofigirl_discovery_resolve_and_gapless_aac_decode() {
    let client = build_http_client(&ProxyMode::System, "", 15).expect("http client");

    let channels = fetch_lofigirl_live_channels(&client)
        .await
        .expect("should discover live Lofi Girl channels");
    println!("Discovered {} live Lofi Girl channels", channels.len());
    assert!(
        channels.len() >= 5,
        "Expected multiple live channels, got {}",
        channels.len()
    );

    let first = &channels[0];
    println!(
        "Testing top live channel: {} ({:?})",
        first.title, first.video_id
    );

    let resolved = resolve_channel_stream(
        &client,
        first,
        &AudioQuality::High,
        &YtdlpProxy::System,
        "",
    )
    .await
    .expect("should resolve live audio stream in pure Rust");
    println!(
        "Resolved stream: codec={} bitrate={}kbps kind={:?}",
        resolved.codec_label, resolved.bitrate_kbps, resolved.kind
    );

    let base_url = match &resolved.kind {
        StreamKind::YoutubeLiveFmp4 { base_url, .. } => base_url.clone(),
        other => panic!("Expected YoutubeLiveFmp4 fast path, got {other:?}"),
    };

    let r0 = client
        .get(&base_url)
        .header("User-Agent", &resolved.user_agent)
        .send()
        .await
        .expect("head segment");
    assert!(r0.status().is_success());
    let head_seq: u64 = r0
        .headers()
        .get("x-head-seqnum")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse().ok())
        .expect("x-head-seqnum header");

    let seg_a = client
        .get(format!("{base_url}&sq={}", head_seq - 1))
        .header("User-Agent", &resolved.user_agent)
        .send()
        .await
        .expect("seg_a")
        .bytes()
        .await
        .expect("seg_a bytes")
        .to_vec();

    let seg_b = client
        .get(format!("{base_url}&sq={head_seq}"))
        .header("User-Agent", &resolved.user_agent)
        .send()
        .await
        .expect("seg_b")
        .bytes()
        .await
        .expect("seg_b bytes")
        .to_vec();

    let mut persistent_decoder = None;
    let mut total_decoded_frames = 0usize;
    let mut peak_abs = 0.0f32;

    for (idx, bytes) in [seg_a, seg_b].into_iter().enumerate() {
        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut reader = IsoMp4Reader::try_new(mss, &FormatOptions::default())
            .expect("IsoMp4Reader should parse YouTube live fMP4");
        let track = reader.tracks().first().expect("audio track").clone();
        if persistent_decoder.is_none() {
            persistent_decoder = Some(
                symphonia::default::get_codecs()
                    .make(&track.codec_params, &DecoderOptions::default())
                    .expect("AAC decoder"),
            );
        }
        let dec = persistent_decoder.as_mut().unwrap();
        let mut seg_frames = 0usize;
        loop {
            let pkt = match reader.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(e) => panic!("next_packet failed: {e}"),
            };
            let decoded = dec.decode(&pkt).expect("AAC decode");
            seg_frames += decoded.frames();
            let mut sbuf = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
            sbuf.copy_interleaved_ref(decoded);
            for &s in sbuf.samples() {
                peak_abs = peak_abs.max(s.abs());
            }
        }
        println!("Segment {} decoded {} PCM frames cleanly", idx + 1, seg_frames);
        assert!(
            seg_frames > 100_000,
            "Expected ~5s of 44.1kHz frames (~220k), got {seg_frames}"
        );
        total_decoded_frames += seg_frames;
    }

    println!(
        "Gapless 2-segment decode SUCCESS: {} total frames (~{:.2}s), peak={:.3}",
        total_decoded_frames,
        total_decoded_frames as f64 / 44_100.0,
        peak_abs
    );
    assert!(peak_abs > 0.01, "Expected audible non-silent audio waveform");
}
