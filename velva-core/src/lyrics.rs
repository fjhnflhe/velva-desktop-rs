use std::path::PathBuf;
use std::sync::OnceLock;

use regex::Regex;
use reqwest::Client;
use serde::Deserialize;

use crate::models::{
    VelvaLyricsSyncLevel, VelvaParsedLyrics, VelvaSyncedLine, VelvaTrack, VelvaWordData,
};

fn time_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[([0-9]{1,3}):([0-9]{2})(?:\.([0-9]{1,3}))?\]").expect("time regex"))
}

fn offset_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\[offset:\s*([+-]?[0-9]+)\]").expect("offset regex"))
}

fn word_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<([0-9]{1,3}):([0-9]{2})(?:\.([0-9]{1,3}))?>").expect("word tag regex"))
}

fn lrc_detect_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[[0-9]{1,3}:[0-9]{2}(?:\.[0-9]{1,3})?\]").expect("lrc detect regex"))
}

#[derive(Debug, Clone, Default)]
pub struct VelvaLyricsFrameState {
    pub active_line_index: isize,
    pub line_progress: f64,
    pub active_word_index: isize,
    pub word_progress: f64,
    pub current_line: Option<VelvaSyncedLine>,
}

impl VelvaLyricsFrameState {
    pub fn new() -> Self {
        Self {
            active_line_index: -1,
            line_progress: 0.0,
            active_word_index: -1,
            word_progress: 0.0,
            current_line: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RichsyncWordRaw {
    c: Option<String>,
    o: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RichsyncLineRaw {
    ts: Option<f64>,
    te: Option<f64>,
    l: Option<Vec<RichsyncWordRaw>>,
}

#[derive(Debug, Deserialize)]
struct LrclibRecord {
    duration: Option<f64>,
    #[serde(rename = "plainLyrics")]
    plain_lyrics: Option<String>,
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
}

pub struct VelvaLyricsEngine;

impl VelvaLyricsEngine {
    fn lyrics_cache_dir() -> Option<PathBuf> {
        let base = std::env::var("XDG_CACHE_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|h| PathBuf::from(h).join(".cache"))
            })?;
        Some(base.join("velva").join("lyrics_cache"))
    }

    fn fnv1a_hex(input: &str) -> String {
        let mut hash: u32 = 2166136261;
        for b in input.as_bytes() {
            hash ^= *b as u32;
            hash = hash.wrapping_mul(16777619);
        }
        format!("{hash:08x}")
    }

    fn cache_path_for(track_id: &str) -> Option<PathBuf> {
        let clean = track_id.trim();
        if clean.is_empty() {
            return None;
        }
        let dir = Self::lyrics_cache_dir()?;
        let safe: String = clean
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect();
        let hash = Self::fnv1a_hex(clean);
        Some(dir.join(format!("{safe}_{hash}.json")))
    }

    pub async fn load_cached_lyrics(track_id: &str) -> Option<VelvaParsedLyrics> {
        let path = Self::cache_path_for(track_id)?;
        let raw = tokio::fs::read_to_string(path).await.ok()?;
        let parsed: VelvaParsedLyrics = serde_json::from_str(&raw).ok()?;
        if !parsed.synced_lines.is_empty()
            || parsed
                .plain_lyrics
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        {
            Some(parsed)
        } else {
            None
        }
    }

    pub async fn save_cached_lyrics(track_id: &str, parsed: &VelvaParsedLyrics) {
        let Some(path) = Self::cache_path_for(track_id) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        if let Ok(json) = serde_json::to_string(parsed) {
            let _ = tokio::fs::write(path, json).await;
        }
    }

    pub fn cache_size_bytes() -> u64 {
        let Some(dir) = Self::lyrics_cache_dir() else {
            return 0;
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
        total
    }

    pub fn clear_cache() {
        let Some(dir) = Self::lyrics_cache_dir() else {
            return;
        };
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Parsea Richsync JSON (Musixmatch con marcas por sílaba/palabra).
    pub fn parse_richsync(json_str: &str) -> Option<Vec<VelvaSyncedLine>> {
        let trimmed = json_str.trim();
        if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
            return None;
        }
        let raw_lines: Vec<RichsyncLineRaw> = serde_json::from_str(trimmed).ok()?;
        if raw_lines.is_empty() {
            return None;
        }

        let mut result = Vec::new();
        for item in raw_lines {
            let Some(ts) = item.ts.filter(|v| v.is_finite()) else {
                continue;
            };
            let te = item.te.filter(|v| v.is_finite()).unwrap_or(ts + 2.0);
            let Some(raw_words) = item.l else {
                continue;
            };

            let start_ms = (ts * 1000.0).round().max(0.0) as u64;
            let end_ms = (te * 1000.0).round().max(0.0) as u64;
            let duration_ms = end_ms.saturating_sub(start_ms);

            let mut words = Vec::new();
            let mut line_text = String::new();

            for j in 0..raw_words.len() {
                let w = &raw_words[j];
                let (Some(c), Some(o)) = (&w.c, w.o.filter(|v| v.is_finite())) else {
                    continue;
                };
                let word_start_ms = start_ms.saturating_add((o * 1000.0).round().max(0.0) as u64);
                let mut next_offset = (te - ts).max(0.0);
                if j + 1 < raw_words.len() {
                    if let Some(next_o) = raw_words[j + 1].o.filter(|v| v.is_finite()) {
                        next_offset = next_o.max(0.0);
                    }
                }
                let word_end_ms =
                    start_ms.saturating_add((next_offset * 1000.0).round().max(0.0) as u64);

                line_text.push_str(c);
                words.push(VelvaWordData {
                    time_ms: word_start_ms,
                    end_ms: word_end_ms.max(word_start_ms + 50),
                    text: c.clone(),
                });
            }

            words.sort_by_key(|w| w.time_ms);

            result.push(VelvaSyncedLine {
                time_ms: start_ms,
                duration_ms: Some(duration_ms),
                text: if line_text.trim().is_empty() {
                    "...".to_string()
                } else {
                    crate::sanitize_display_text(&line_text)
                },
                words: if words.is_empty() { None } else { Some(words) },
            });
        }

        result.sort_by_key(|l| l.time_ms);
        Some(result)
    }

    fn parse_fraction_ms(frac: Option<&str>) -> u64 {
        let Some(f) = frac else {
            return 0;
        };
        let mut ms: u64 = 0;
        let mut count = 0;
        for b in f.bytes().take(3) {
            if !b.is_ascii_digit() {
                break;
            }
            ms = ms * 10 + (b - b'0') as u64;
            count += 1;
        }
        while count < 3 {
            ms *= 10;
            count += 1;
        }
        ms
    }

    /// Parsea LRC estándar y Enhanced LRC (`[mm:ss.xx]`, `[offset:±ms]`, `<mm:ss.xxx>`).
    pub fn parse_lrc(lrc_text: &str) -> Vec<VelvaSyncedLine> {
        let time_re = time_regex();
        let offset_re = offset_regex();
        let word_re = word_tag_regex();

        let lines: Vec<&str> = lrc_text.lines().collect();
        let mut lrc_offset_ms: i64 = 0;

        for line in &lines {
            if let Some(caps) = offset_re.captures(line.trim()) {
                if let Some(m) = caps.get(1) {
                    if let Ok(parsed) = m.as_str().parse::<i64>() {
                        lrc_offset_ms = parsed.clamp(-3_600_000, 3_600_000);
                    }
                }
            }
        }

        let mut result: Vec<VelvaSyncedLine> = Vec::new();

        for raw_line in &lines {
            let line = raw_line.trim();
            if line.is_empty() || offset_re.is_match(line) {
                continue;
            }

            let mut timestamps: Vec<u64> = Vec::new();
            for caps in time_re.captures_iter(line) {
                let mins = caps
                    .get(1)
                    .and_then(|m| m.as_str().parse::<i64>().ok())
                    .unwrap_or(0);
                let secs = caps
                    .get(2)
                    .and_then(|m| m.as_str().parse::<i64>().ok())
                    .unwrap_or(0);
                let ms_frac = Self::parse_fraction_ms(caps.get(3).map(|m| m.as_str())) as i64;
                let total_ms = mins
                    .saturating_mul(60)
                    .saturating_add(secs)
                    .saturating_mul(1000)
                    .saturating_add(ms_frac)
                    .saturating_sub(lrc_offset_ms)
                    .max(0) as u64;
                timestamps.push(total_ms);
            }

            if timestamps.is_empty() {
                continue;
            }

            let raw_content = time_re.replace_all(line, "").to_string();
            let mut parsed_words: Vec<VelvaWordData> = Vec::new();
            let word_matches: Vec<regex::Captures<'_>> =
                word_re.captures_iter(&raw_content).collect();

            if !word_matches.is_empty() {
                let first_start = word_matches[0].get(0).map(|m| m.start()).unwrap_or(0);
                let leading_text = &raw_content[..first_start];
                if !leading_text.trim().is_empty() {
                    parsed_words.push(VelvaWordData {
                        time_ms: timestamps[0],
                        end_ms: timestamps[0] + 50,
                        text: leading_text.to_string(),
                    });
                }

                for idx in 0..word_matches.len() {
                    let caps = &word_matches[idx];
                    let Some(full_match) = caps.get(0) else {
                        continue;
                    };
                    let w_mins = caps
                        .get(1)
                        .and_then(|m| m.as_str().parse::<i64>().ok())
                        .unwrap_or(0);
                    let w_secs = caps
                        .get(2)
                        .and_then(|m| m.as_str().parse::<i64>().ok())
                        .unwrap_or(0);
                    let w_ms_frac = Self::parse_fraction_ms(caps.get(3).map(|m| m.as_str())) as i64;
                    let word_start_ms = w_mins
                        .saturating_mul(60)
                        .saturating_add(w_secs)
                        .saturating_mul(1000)
                        .saturating_add(w_ms_frac)
                        .saturating_sub(lrc_offset_ms)
                        .max(0) as u64;

                    let content_start = full_match.end();
                    let content_end = if idx + 1 < word_matches.len() {
                        word_matches[idx + 1].get(0).unwrap().start()
                    } else {
                        raw_content.len()
                    };
                    let word_text = &raw_content[content_start..content_end];
                    if !word_text.trim().is_empty() {
                        parsed_words.push(VelvaWordData {
                            time_ms: word_start_ms,
                            end_ms: word_start_ms + 50,
                            text: word_text.to_string(),
                        });
                    }
                }

                parsed_words.sort_by_key(|w| w.time_ms);
                for w in 0..parsed_words.len().saturating_sub(1) {
                    let next_start = parsed_words[w + 1].time_ms;
                    parsed_words[w].end_ms = next_start.max(parsed_words[w].time_ms + 50);
                }
            }

            let mut text_without_times = word_re.replace_all(&raw_content, "").trim().to_string();
            if text_without_times.is_empty() {
                text_without_times = "...".to_string();
            }

            for (t_idx, &ts) in timestamps.iter().enumerate() {
                let line_words = if !parsed_words.is_empty() {
                    let delta = if t_idx > 0 {
                        ts as i64 - timestamps[0] as i64
                    } else {
                        0
                    };
                    let mut cloned: Vec<VelvaWordData> = parsed_words
                        .iter()
                        .map(|w| {
                            let shifted_start = (w.time_ms as i64 + delta).max(0) as u64;
                            let shifted_end =
                                (w.end_ms as i64 + delta).max(shifted_start as i64 + 50) as u64;
                            VelvaWordData {
                                time_ms: shifted_start,
                                end_ms: shifted_end,
                                text: w.text.clone(),
                            }
                        })
                        .collect();
                    cloned.sort_by_key(|w| w.time_ms);
                    Some(cloned)
                } else {
                    None
                };

                result.push(VelvaSyncedLine {
                    time_ms: ts,
                    duration_ms: None,
                    text: crate::sanitize_display_text(&text_without_times),
                    words: line_words,
                });
            }
        }

        result.sort_by_key(|l| l.time_ms);

        for i in 0..result.len() {
            let dur = if i + 1 < result.len() {
                result[i + 1]
                    .time_ms
                    .saturating_sub(result[i].time_ms)
                    .max(500)
            } else {
                4000
            };
            result[i].duration_ms = Some(dur);
            let line_end_ms = result[i].time_ms + dur;
            if let Some(ref mut words) = result[i].words {
                if let Some(last_w) = words.last_mut() {
                    last_w.end_ms = line_end_ms.max(last_w.time_ms + 50);
                }
            }
        }

        result
    }

    pub fn parse_lyrics(raw: &str) -> VelvaParsedLyrics {
        if raw.trim().is_empty() {
            return VelvaParsedLyrics {
                synced_lines: Vec::new(),
                plain_lyrics: None,
                sync_level: VelvaLyricsSyncLevel::Plain,
                provider: "none".to_string(),
            };
        }

        if let Some(rich) = Self::parse_richsync(raw) {
            if !rich.is_empty() {
                let plain = rich
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                return VelvaParsedLyrics {
                    synced_lines: rich,
                    plain_lyrics: Some(plain),
                    sync_level: VelvaLyricsSyncLevel::SyllableLevel,
                    provider: "richsync".to_string(),
                };
            }
        }

        if lrc_detect_regex().is_match(raw) {
            let lrc_lines = Self::parse_lrc(raw);
            if !lrc_lines.is_empty() {
                let has_words = lrc_lines
                    .iter()
                    .any(|l| l.words.as_ref().map(|w| !w.is_empty()).unwrap_or(false));
                let plain = lrc_lines
                    .iter()
                    .map(|l| l.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                return VelvaParsedLyrics {
                    synced_lines: lrc_lines,
                    plain_lyrics: Some(plain),
                    sync_level: if has_words {
                        VelvaLyricsSyncLevel::WordLevel
                    } else {
                        VelvaLyricsSyncLevel::LineLevel
                    },
                    provider: "lrc".to_string(),
                };
            }
        }

        VelvaParsedLyrics {
            synced_lines: Vec::new(),
            plain_lyrics: Some(raw.to_string()),
            sync_level: VelvaLyricsSyncLevel::Plain,
            provider: "plain".to_string(),
        }
    }

    pub fn compute_frame_state(
        lines: &[VelvaSyncedLine],
        current_ms: u64,
        offset_ms: i64,
    ) -> VelvaLyricsFrameState {
        let mut state = VelvaLyricsFrameState::new();
        if lines.is_empty() {
            return state;
        }

        let effective_ms = (current_ms as i64 + offset_ms).max(0) as u64;

        let mut active_idx: isize = -1;
        let mut low: isize = 0;
        let mut high: isize = lines.len() as isize - 1;
        while low <= high {
            let mid = (low + high) / 2;
            if lines[mid as usize].time_ms <= effective_ms {
                active_idx = mid;
                low = mid + 1;
            } else {
                high = mid - 1;
            }
        }

        state.active_line_index = active_idx;
        if active_idx >= 0 && (active_idx as usize) < lines.len() {
            let cur_line = &lines[active_idx as usize];
            state.current_line = Some(cur_line.clone());

            let duration = cur_line.duration_ms.unwrap_or(3000).max(1);
            let elapsed = effective_ms.saturating_sub(cur_line.time_ms);
            state.line_progress = (elapsed as f64 / duration as f64).min(1.0);

            if let Some(words) = &cur_line.words {
                if !words.is_empty() {
                    let mut active_w_idx: isize = -1;
                    let mut w_low: isize = 0;
                    let mut w_high: isize = words.len() as isize - 1;
                    while w_low <= w_high {
                        let w_mid = (w_low + w_high) / 2;
                        if words[w_mid as usize].time_ms <= effective_ms {
                            active_w_idx = w_mid;
                            w_low = w_mid + 1;
                        } else {
                            w_high = w_mid - 1;
                        }
                    }
                    state.active_word_index = active_w_idx;
                    if active_w_idx >= 0 {
                        let active_word = &words[active_w_idx as usize];
                        let word_dur = active_word
                            .end_ms
                            .saturating_sub(active_word.time_ms)
                            .max(1);
                        let word_elapsed = effective_ms.saturating_sub(active_word.time_ms);
                        state.word_progress =
                            (word_elapsed as f64 / word_dur as f64).clamp(0.0, 1.0);
                    }
                }
            }
        }

        state
    }

    /// Obtiene letras usando primero caché local en disco y luego LRCLIB.
    pub async fn fetch_lyrics_for_track(
        http: &Client,
        _api_base_url: Option<&str>,
        track: &VelvaTrack,
    ) -> VelvaParsedLyrics {
        if let Some(cached) = Self::load_cached_lyrics(&track.id).await {
            return cached;
        }

        if let Some(lrclib) = Self::fetch_lrclib_lyrics(http, track).await {
            Self::save_cached_lyrics(&track.id, &lrclib).await;
            return lrclib;
        }

        VelvaParsedLyrics {
            synced_lines: Vec::new(),
            plain_lyrics: None,
            sync_level: VelvaLyricsSyncLevel::Plain,
            provider: "none".to_string(),
        }
    }

    async fn fetch_lrclib_lyrics(http: &Client, track: &VelvaTrack) -> Option<VelvaParsedLyrics> {
        let title = track.title.trim();
        if title.is_empty() {
            return None;
        }
        let artist_parts: Vec<&str> = track
            .artists
            .iter()
            .map(|a| a.name.trim())
            .filter(|name| {
                !name.is_empty()
                    && !matches!(
                        name.to_lowercase().as_str(),
                        "archivo local"
                            | "youtube music"
                            | "unknown artist"
                            | "artista desconocido"
                    )
            })
            .collect();
        let artist = artist_parts.join(", ");
        let duration_sec = (track.duration_ms as f64 / 1000.0).round() as i64;

        if !artist.is_empty() && duration_sec > 0 {
            let get_url = format!(
                "https://lrclib.net/api/get?track_name={}&artist_name={}&duration={}",
                urlencoding::encode(title),
                urlencoding::encode(&artist),
                duration_sec
            );
            if let Ok(resp) = http
                .get(&get_url)
                .header("User-Agent", "VelvaDesktop/1.0")
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(record) = resp.json::<LrclibRecord>().await {
                        let text = record
                            .synced_lyrics
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| record.plain_lyrics.filter(|s| !s.trim().is_empty()));
                        if let Some(raw) = text {
                            let mut parsed = Self::parse_lyrics(&raw);
                            parsed.provider = "lrclib".to_string();
                            return Some(parsed);
                        }
                    }
                }
            }
        }

        let search_url = if !artist.is_empty() {
            format!(
                "https://lrclib.net/api/search?track_name={}&artist_name={}",
                urlencoding::encode(title),
                urlencoding::encode(&artist)
            )
        } else {
            format!(
                "https://lrclib.net/api/search?q={}",
                urlencoding::encode(title)
            )
        };

        let resp = http
            .get(&search_url)
            .header("User-Agent", "VelvaDesktop/1.0")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let records = resp.json::<Vec<LrclibRecord>>().await.ok()?;
        if records.is_empty() {
            return None;
        }

        let mut best_synced: Option<&LrclibRecord> = None;
        let mut best_synced_diff = i64::MAX;
        for r in &records {
            if r.synced_lyrics
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
            {
                let diff = if duration_sec > 0 {
                    r.duration
                        .map(|d| (d.round() as i64 - duration_sec).abs())
                        .unwrap_or(999)
                } else {
                    0
                };
                if diff <= 15 && diff < best_synced_diff {
                    best_synced_diff = diff;
                    best_synced = Some(r);
                }
            }
        }

        if let Some(rec) = best_synced {
            if let Some(raw) = &rec.synced_lyrics {
                let mut parsed = Self::parse_lyrics(raw);
                parsed.provider = "lrclib".to_string();
                return Some(parsed);
            }
        }

        let mut best_plain: Option<&LrclibRecord> = None;
        let mut best_plain_diff = i64::MAX;
        for r in &records {
            if r.plain_lyrics
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
            {
                let diff = if duration_sec > 0 {
                    r.duration
                        .map(|d| (d.round() as i64 - duration_sec).abs())
                        .unwrap_or(999)
                } else {
                    0
                };
                if diff <= 20 && diff < best_plain_diff {
                    best_plain_diff = diff;
                    best_plain = Some(r);
                }
            }
        }

        if let Some(rec) = best_plain {
            if let Some(raw) = &rec.plain_lyrics {
                let mut parsed = Self::parse_lyrics(raw);
                parsed.provider = "lrclib".to_string();
                return Some(parsed);
            }
        }

        None
    }
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn regression_vlv_prs_001_unicode_digits_in_lrc_must_not_panic() {
        let input = "[offset:-9223372036854775808]\n[00:01.٠١] <00:01.０> test\n[00:02.50] ok";
        let lines = VelvaLyricsEngine::parse_lrc(input);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "ok");
    }

    #[test]
    fn regression_richsync_nan_and_negative_offsets_safe() {
        let json = r#"[{"ts": -10.5, "te": -1.0, "l": [{"c": "hi", "o": -5.0}], "x": "hi"}]"#;
        let _ = VelvaLyricsEngine::parse_richsync(json);
        let lrc = "[offset:-999999999999]\n[00:01.00] hello";
        let parsed = VelvaLyricsEngine::parse_lrc(lrc);
        assert_eq!(parsed.len(), 1);
    }
}
