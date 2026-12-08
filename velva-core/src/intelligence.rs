use std::collections::{HashMap, HashSet};

use chrono::{Local, Timelike, Utc};
use rand::Rng;
use tokio::task::JoinSet;

use crate::catalog::VelvaCatalogClient;
use crate::models::{
    VelvaArtistTransition, VelvaPlayEventRecord, VelvaRecommendationBundle, VelvaTrack,
};

pub const VELVA_TASTE_LAMBDA: f64 = std::f64::consts::LN_2 / 14.0;

pub fn normalize_track_title(raw: &str) -> String {
    let lower = raw.to_lowercase();
    // Quitar contenido entre paréntesis (...) y corchetes [...] en O(N)
    let mut s = String::with_capacity(lower.len());
    let mut paren_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    for ch in lower.chars() {
        match ch {
            '(' => paren_depth += 1,
            ')' => {
                if paren_depth > 0 {
                    paren_depth -= 1;
                    if paren_depth == 0 && bracket_depth == 0 {
                        s.push(' ');
                    }
                }
            }
            '[' => bracket_depth += 1,
            ']' => {
                if bracket_depth > 0 {
                    bracket_depth -= 1;
                    if paren_depth == 0 && bracket_depth == 0 {
                        s.push(' ');
                    }
                }
            }
            _ if paren_depth == 0 && bracket_depth == 0 => s.push(ch),
            _ => {}
        }
    }

    // Quitar patrones feat., ft., " - "
    s = s
        .replace("feat.", " ")
        .replace("ft.", " ")
        .replace(" - ", " ");

    // Dejar sólo alfanumérico en minúsculas y espacios
    let filtered: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();

    filtered.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone)]
pub struct VelvaSeedArtist {
    pub id: String,
    pub name: String,
    pub browse_id: Option<String>,
    pub score: f64,
}

#[derive(Debug, Clone, Default)]
pub struct VelvaTasteProfile {
    pub track_scores: HashMap<String, f64>,
    pub artist_scores: HashMap<String, f64>,
    pub slot_artist_scores: [HashMap<String, f64>; 3],
    pub transitions: HashMap<(String, String), f64>,
    pub last_played_ms: HashMap<String, i64>,
    pub top_artists: Vec<VelvaSeedArtist>,
    pub track_play_counts: HashMap<String, u32>,
    pub track_habituation_dose: HashMap<String, f64>,
}

fn intern_artist_idx(
    id: &str,
    artists: &mut Vec<String>,
    artist_idx: &mut HashMap<String, usize>,
) -> usize {
    if let Some(&idx) = artist_idx.get(id) {
        idx
    } else {
        let idx = artists.len();
        artists.push(id.to_string());
        artist_idx.insert(id.to_string(), idx);
        idx
    }
}

/// Construye el mapa de transiciones de Markov con suavizado bayesiano de Dirichlet
/// (`kappa = 1.2`) sobre la afinidad base del artista destino y difusión de 2 saltos (`0.25 * P^2`).
fn build_markov_transitions(
    events: &[VelvaPlayEventRecord],
    external_transitions: &[VelvaArtistTransition],
    artist_scores: &HashMap<String, f64>,
) -> HashMap<(String, String), f64> {
    let mut raw_pairs: HashMap<(String, String), u64> = HashMap::new();
    let mut total_from: HashMap<String, u64> = HashMap::new();

    if !external_transitions.is_empty() {
        for t in external_transitions {
            if t.count == 0
                || t.from_artist_id.is_empty()
                || t.to_artist_id.is_empty()
                || t.from_artist_id == t.to_artist_id
            {
                continue;
            }
            let pair_entry = raw_pairs
                .entry((t.from_artist_id.clone(), t.to_artist_id.clone()))
                .or_insert(0);
            *pair_entry = pair_entry.saturating_add(t.count);
            let total_entry = total_from.entry(t.from_artist_id.clone()).or_insert(0);
            *total_entry = total_entry.saturating_add(t.count);
        }
    } else {
        // Inferir de eventos consecutivos ordenados temporalmente
        let mut sorted_events: Vec<&VelvaPlayEventRecord> = events.iter().collect();
        sorted_events.sort_by_key(|e| e.timestamp);
        for window in sorted_events.windows(2) {
            let from = &window[0].artist_id;
            let to = &window[1].artist_id;
            if from != to && !from.is_empty() && !to.is_empty() {
                let pair_entry = raw_pairs.entry((from.clone(), to.clone())).or_insert(0);
                *pair_entry = pair_entry.saturating_add(1);
                let total_entry = total_from.entry(from.clone()).or_insert(0);
                *total_entry = total_entry.saturating_add(1);
            }
        }
    }

    if raw_pairs.is_empty() {
        return HashMap::new();
    }

    let mut artists: Vec<String> = Vec::new();
    let mut artist_idx: HashMap<String, usize> = HashMap::new();
    let mut adj_counts: Vec<Vec<(usize, u64)>> = Vec::new();

    for ((from, to), count) in &raw_pairs {
        let u = intern_artist_idx(from, &mut artists, &mut artist_idx);
        let v = intern_artist_idx(to, &mut artists, &mut artist_idx);
        if adj_counts.len() < artists.len() {
            adj_counts.resize_with(artists.len(), Vec::new);
        }
        adj_counts[u].push((v, *count));
    }

    let n = artists.len();
    let baseline: Vec<f64> = artists
        .iter()
        .map(|id| {
            let score = artist_scores.get(id).copied().unwrap_or(0.0);
            if score.is_finite() {
                ((score + 1.0) * 0.5).clamp(0.05, 1.0)
            } else {
                0.5
            }
        })
        .collect();

    const KAPPA: f64 = 1.2;
    let mut p1: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n];
    for from in 0..n {
        if adj_counts[from].is_empty() {
            continue;
        }
        let n_from = total_from.get(&artists[from]).copied().unwrap_or(0) as f64;
        if n_from <= 0.0 {
            continue;
        }
        let prior_sum: f64 = adj_counts[from]
            .iter()
            .map(|&(to, _)| baseline[to])
            .sum();
        let denom = n_from + KAPPA;
        for &(to, count) in &adj_counts[from] {
            let pi = if prior_sum > 0.0 {
                baseline[to] / prior_sum
            } else {
                1.0 / (adj_counts[from].len() as f64)
            };
            let prob = (count as f64 + KAPPA * pi) / denom;
            p1[from].push((to, prob));
        }
    }

    let mut trans_map: HashMap<(String, String), f64> = HashMap::new();
    let mut acc = vec![0.0_f64; n];
    let mut mark = vec![0_usize; n];
    let mut touched: Vec<usize> = Vec::new();

    for from in 0..n {
        if p1[from].is_empty() {
            continue;
        }
        let stamp = from + 1;
        touched.clear();

        for &(to, w1) in &p1[from] {
            if mark[to] != stamp {
                mark[to] = stamp;
                touched.push(to);
            }
            acc[to] += w1;
        }

        // Difusión de 2 saltos P^(2) = P * P evitando auto-lazos
        for &(mid, w_fm) in &p1[from] {
            for &(to, w_mt) in &p1[mid] {
                if to == from {
                    continue;
                }
                if mark[to] != stamp {
                    mark[to] = stamp;
                    touched.push(to);
                }
                acc[to] += 0.25 * w_fm * w_mt;
            }
        }

        let row_sum: f64 = touched.iter().map(|&to| acc[to]).sum();
        for &to in &touched {
            if row_sum > 0.0 {
                let val = acc[to] / row_sum;
                if val > 0.0 {
                    trans_map.insert((artists[from].clone(), artists[to].clone()), val);
                }
            }
            acc[to] = 0.0;
        }
    }

    trans_map
}

impl VelvaTasteProfile {
    pub fn compute_profile(
        events: &[VelvaPlayEventRecord],
        external_transitions: &[VelvaArtistTransition],
        mut last_played_ms: HashMap<String, i64>,
    ) -> Self {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();

        // 1. Completa last_played_ms desde events
        for ev in events {
            let entry = last_played_ms
                .entry(ev.track_id.clone())
                .or_insert(ev.timestamp);
            if ev.timestamp > *entry {
                *entry = ev.timestamp;
            }
        }

        let mut raw_track_scores: HashMap<String, f64> = HashMap::new();
        let mut raw_artist_scores: HashMap<String, f64> = HashMap::new();
        let mut artist_names: HashMap<String, String> = HashMap::new();
        let mut raw_slot_scores: [HashMap<String, f64>; 3] =
            [HashMap::new(), HashMap::new(), HashMap::new()];
        let mut track_play_counts: HashMap<String, u32> = HashMap::new();
        let mut track_habituation_dose: HashMap<String, f64> = HashMap::new();

        for ev in events {
            if !ev.artist_name.is_empty() {
                artist_names.insert(ev.artist_id.clone(), ev.artist_name.clone());
            }

            let delta_ms = now_ms.saturating_sub(ev.timestamp).max(0) as f64;
            let d_days = (delta_ms / (1000.0 * 86400.0)).max(0.0);
            let delta_h = (delta_ms / 3_600_000.0).max(0.0);
            let time_decay =
                0.62 * (-d_days / 4.5).exp() + 0.38 * (1.0 + 0.25 * d_days).powf(-0.45);

            let r = if ev.completion_ratio.is_finite() {
                ev.completion_ratio.clamp(0.0, 1.0)
            } else {
                0.0
            };

            let bonus = if r >= 0.75 { 0.5 } else { 0.0 };
            let liked = if ev.liked { 3.8 } else { 0.0 };
            let playlist_added = if ev.playlist_added { 2.6 } else { 0.0 };
            let w_skip = if ev.skipped {
                3.2 * (-3.5 * r).exp()
            } else {
                0.0
            };

            let event_weight =
                time_decay * (2.2 * r + bonus + liked + playlist_added - w_skip);

            *raw_track_scores.entry(ev.track_id.clone()).or_insert(0.0) += event_weight;
            *raw_artist_scores.entry(ev.artist_id.clone()).or_insert(0.0) += event_weight;

            let slot = (ev.time_slot as usize) % 3;
            *raw_slot_scores[slot]
                .entry(ev.artist_id.clone())
                .or_insert(0.0) += event_weight;

            if !ev.track_id.is_empty() {
                let count = track_play_counts.entry(ev.track_id.clone()).or_insert(0);
                *count = count.saturating_add(1);

                if !ev.skipped {
                    *track_habituation_dose
                        .entry(ev.track_id.clone())
                        .or_insert(0.0) += (-delta_h / 36.0).exp();
                }
            }
        }

        // Saturación firmada tanh en [-1, 1] (val/5.5 track, val/7.5 artist)
        let mut track_scores = HashMap::new();
        for (id, val) in raw_track_scores {
            track_scores.insert(id, (val / 5.5).tanh());
        }

        let mut artist_scores = HashMap::new();
        for (id, val) in &raw_artist_scores {
            artist_scores.insert(id.clone(), (val / 7.5).tanh());
        }

        let mut slot_artist_scores: [HashMap<String, f64>; 3] =
            [HashMap::new(), HashMap::new(), HashMap::new()];
        for slot in 0..3 {
            for (id, val) in &raw_slot_scores[slot] {
                slot_artist_scores[slot].insert(id.clone(), (val / 7.5).tanh());
            }
        }

        // Transiciones de Markov con Dirichlet smoothing + difusión 2-hop
        let trans_map = build_markov_transitions(events, external_transitions, &artist_scores);

        // Artistas top semillas
        let mut seed_candidates: Vec<VelvaSeedArtist> = artist_scores
            .iter()
            .map(|(id, &score)| {
                let name = artist_names.get(id).cloned().unwrap_or_else(|| id.clone());
                let browse_id = if id.starts_with("UC") || id.starts_with("MPLA") {
                    Some(id.clone())
                } else {
                    None
                };
                VelvaSeedArtist {
                    id: id.clone(),
                    name,
                    browse_id,
                    score,
                }
            })
            .collect();
        seed_candidates.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        Self {
            track_scores,
            artist_scores,
            slot_artist_scores,
            transitions: trans_map,
            last_played_ms,
            top_artists: seed_candidates,
            track_play_counts,
            track_habituation_dose,
        }
    }

    pub fn get_artist_affinity_percent(&self, key: &str) -> u8 {
        let score = self.artist_scores.get(key).copied().unwrap_or(0.0);
        let pct = ((score.max(0.0) / 1.0) * 100.0).round();
        pct.clamp(0.0, 100.0) as u8
    }

    pub fn score_candidate(
        &self,
        track: &VelvaTrack,
        g_sim: f64,
        now_ms: i64,
        radio_mode: bool,
        last_artist_id: Option<&str>,
        propagated_artist_aff: Option<f64>,
    ) -> f64 {
        // A_eff: Afinidad de artista o propagada
        let first_artist = track.artists.first();
        let artist_browse = first_artist.and_then(|a| a.browse_id.as_deref());
        let artist_name = track.primary_artist_name();
        let artist_id = track.primary_artist_id();

        let direct_aff = artist_browse
            .and_then(|b| self.artist_scores.get(b))
            .or_else(|| self.artist_scores.get(artist_name))
            .or_else(|| self.artist_scores.get(artist_id))
            .copied();

        let a_eff = direct_aff.or(propagated_artist_aff).unwrap_or(0.0);

        // S_ctx: Afinidad por franja horaria y transiciones de Markov
        let hour = Local::now().hour();
        let slot = if hour < 12 {
            0
        } else if hour < 19 {
            1
        } else {
            2
        };
        let slot_aff = artist_browse
            .and_then(|b| self.slot_artist_scores[slot].get(b))
            .or_else(|| self.slot_artist_scores[slot].get(artist_name))
            .or_else(|| self.slot_artist_scores[slot].get(artist_id))
            .copied()
            .unwrap_or(0.0);

        let markov_aff = if let Some(last_a) = last_artist_id {
            self.transitions
                .get(&(last_a.to_string(), artist_id.to_string()))
                .or_else(|| {
                    self.transitions
                        .get(&(last_a.to_string(), artist_name.to_string()))
                })
                .copied()
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let s_ctx = 0.5 * slot_aff + 0.5 * markov_aff;

        // Novelty: 1.0 si nunca escuchado, decrementa con score positivo previo
        let prev_score = self.track_scores.get(&track.id).copied().unwrap_or(0.0);
        let novelty = if prev_score <= 0.0 {
            1.0
        } else {
            (1.0 - prev_score).max(0.1)
        };

        // Fatiga neurobiológica Groves-Thompson con dosis de habituación reciente
        let tau = if radio_mode { 24.0 } else { 48.0 };
        let raw_hab = self
            .track_habituation_dose
            .get(&track.id)
            .copied()
            .unwrap_or(0.0);
        let d_hab = if raw_hab.is_finite() {
            raw_hab.max(0.0)
        } else {
            0.0
        };
        let p_fat = if let Some(&last_ms) = self.last_played_ms.get(&track.id) {
            let delta_h = (now_ms.saturating_sub(last_ms).max(0) as f64) / 3_600_000.0;
            ((1.0 - (-delta_h / tau).exp()) / (1.0 + 0.18 * d_hab * d_hab)).clamp(0.03, 1.0)
        } else {
            (1.0 / (1.0 + 0.18 * d_hab * d_hab)).clamp(0.03, 1.0)
        };

        if radio_mode {
            // Radio: 0.55*G_sim + 0.25*A_eff + 0.12*S_ctx + 0.08*novelty
            (0.55 * g_sim + 0.25 * a_eff + 0.12 * s_ctx + 0.08 * novelty) * p_fat
        } else {
            // Feed: (0.40*G_sim + 0.28*A_eff + 0.14*S_ctx + 0.18*novelty) * P_fat
            (0.40 * g_sim + 0.28 * a_eff + 0.14 * s_ctx + 0.18 * novelty) * p_fat
        }
    }

    pub fn score_for_you(
        &self,
        track: &VelvaTrack,
        g_sim: f64,
        now_ms: i64,
        is_fallback: bool,
    ) -> f64 {
        let base = self.score_candidate(track, g_sim, now_ms, false, None, None);
        let penalty = if is_fallback { 0.25 } else { 0.0 };
        let n_plays = self
            .track_play_counts
            .get(&track.id)
            .copied()
            .unwrap_or(0);
        let bonus_ucb = 0.11 / (1.0 + n_plays as f64).sqrt();
        let mut rng = rand::thread_rng();
        let jitter = rng.gen_range(0.0..0.008);
        base - penalty + bonus_ucb + jitter
    }

    pub fn score_radio_candidate(
        &self,
        track: &VelvaTrack,
        g_sim: f64,
        now_ms: i64,
        last_artist_id: Option<&str>,
        propagated_artist_aff: Option<f64>,
    ) -> f64 {
        self.score_candidate(
            track,
            g_sim,
            now_ms,
            true,
            last_artist_id,
            propagated_artist_aff,
        )
    }
}

pub struct VelvaRecommendationEngine {
    pub latest_profile: Option<VelvaTasteProfile>,
}

impl VelvaRecommendationEngine {
    pub fn new() -> Self {
        Self {
            latest_profile: None,
        }
    }

    pub fn get_artist_affinity_percent(&self, key: &str) -> u8 {
        self.latest_profile
            .as_ref()
            .map(|p| p.get_artist_affinity_percent(key))
            .unwrap_or(0)
    }

    pub fn apply_diversity(
        ordered: &[VelvaTrack],
        limit: usize,
        initial: &[VelvaTrack],
    ) -> Vec<VelvaTrack> {
        let mut result: Vec<VelvaTrack> = Vec::new();
        let mut seen_titles: HashSet<String> = HashSet::new();

        for t in initial {
            seen_titles.insert(normalize_track_title(&t.title));
        }

        let mut recent_artists: Vec<String> = initial
            .iter()
            .map(|t| t.primary_artist_name().to_lowercase())
            .collect();

        for track in ordered {
            if result.len() >= limit {
                break;
            }
            let norm_title = normalize_track_title(&track.title);
            if norm_title.is_empty() || seen_titles.contains(&norm_title) {
                continue;
            }

            let art_name = track.primary_artist_name().to_lowercase();
            // Ventana de 3 pistas sin repetir artista
            let in_recent_window = recent_artists.iter().rev().take(3).any(|a| a == &art_name);

            if in_recent_window && ordered.len() > limit {
                continue;
            }

            seen_titles.insert(norm_title);
            recent_artists.push(art_name);
            result.push(track.clone());
        }

        // Si faltaron pistas por restricciones de artista, rellenar relajando la ventana
        if result.len() < limit {
            for track in ordered {
                if result.len() >= limit {
                    break;
                }
                let norm_title = normalize_track_title(&track.title);
                if seen_titles.contains(&norm_title) {
                    continue;
                }
                seen_titles.insert(norm_title);
                result.push(track.clone());
            }
        }

        result
    }

    pub async fn generate_recommendations(
        &mut self,
        events: &[VelvaPlayEventRecord],
        transitions: &[VelvaArtistTransition],
        last_played_ms: HashMap<String, i64>,
        catalog: &VelvaCatalogClient,
        fallback: &[VelvaTrack],
    ) -> VelvaRecommendationBundle {
        let empty_set = HashSet::new();
        self.generate_recommendations_excluding(
            events,
            transitions,
            last_played_ms,
            catalog,
            fallback,
            &empty_set,
        )
        .await
    }

    pub async fn generate_recommendations_excluding(
        &mut self,
        events: &[VelvaPlayEventRecord],
        transitions: &[VelvaArtistTransition],
        last_played_ms: HashMap<String, i64>,
        catalog: &VelvaCatalogClient,
        fallback: &[VelvaTrack],
        exclude_ids: &HashSet<String>,
    ) -> VelvaRecommendationBundle {
        let profile = VelvaTasteProfile::compute_profile(events, transitions, last_played_ms);
        self.latest_profile = Some(profile.clone());
        let now_ms = Utc::now().timestamp_millis();

        // Identificar últimos 10 eventos a excluir
        let mut recent_10_ids: HashSet<String> = HashSet::new();
        let mut sorted_events = events.to_vec();
        sorted_events.sort_by_key(|e| e.timestamp);
        for ev in sorted_events.iter().rev().take(10) {
            recent_10_ids.insert(ev.track_id.clone());
        }

        let is_junk = |t: &VelvaTrack| -> bool {
            let title = t.title.to_lowercase();
            if title.contains("8-bit")
                || title.contains("8bit")
                || title.contains("karaoke")
                || title.contains("sped up")
                || title.contains("speed up")
                || title.contains("slowed")
                || title.contains("nightcore")
            {
                return true;
            }
            if t.duration_ms > 720 * 1000 {
                return true;
            }
            false
        };

        // Top semillas
        let top_seeds: Vec<VelvaSeedArtist> = profile.top_artists.iter().take(3).cloned().collect();

        // JoinSet para concurrencia
        let mut join_set = JoinSet::new();

        // 1. Hasta 3 radios de semillas
        for seed in &top_seeds {
            let cat = catalog.clone();
            let seed_id = seed.id.clone();
            let seed_browse = seed.browse_id.clone();
            join_set.spawn(async move {
                let id_to_use = seed_browse.unwrap_or(seed_id);
                let tracks = cat
                    .fetch_radio_candidates(&id_to_use, 25)
                    .await
                    .unwrap_or_default();
                ("radio", tracks, None, 0.0)
            });
        }

        // 2. Hasta 2 perfiles de artistas top
        let top_profile_artists: Vec<VelvaSeedArtist> =
            profile.top_artists.iter().take(2).cloned().collect();
        for seed in &top_profile_artists {
            let cat = catalog.clone();
            let name = seed.name.clone();
            let browse = seed.browse_id.clone();
            join_set.spawn(async move {
                let prof = cat
                    .fetch_artist_profile(&name, browse.as_deref())
                    .await
                    .ok()
                    .flatten();
                if let Some(p) = prof {
                    ("artist_profile", p.top_tracks, Some(p.related_artists), 0.0)
                } else {
                    ("artist_profile", Vec::new(), None, 0.0)
                }
            });
        }

        // 3. Artistas relacionados a buscar
        let mut related_to_fetch = Vec::new();
        let mut seed_radio_candidates = Vec::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok((kind, tracks, rels, _)) = res {
                match kind {
                    "radio" => seed_radio_candidates.push(tracks),
                    "artist_profile" => {
                        if let Some(r_list) = rels {
                            related_to_fetch.extend(r_list.into_iter().take(2));
                        }
                    }
                    _ => {}
                }
            }
        }

        // Buscar artistas relacionados; las radios de semilla ya se descargaron arriba.
        let mut second_set = JoinSet::new();

        for rel in related_to_fetch.into_iter().take(2) {
            let cat = catalog.clone();
            let name = rel.name.clone();
            let parent_aff = profile.artist_scores.get(&rel.id).copied().unwrap_or(0.5);
            second_set.spawn(async move {
                let tracks = cat.search_tracks(&name).await.unwrap_or_default();
                ("related", tracks, parent_aff * 0.65)
            });
        }

        // Recolectar candidatos
        let mut raw_candidates: Vec<(VelvaTrack, f64, f64)> = Vec::new(); // (track, g_sim, prop_aff)
        let mut hit_counts: HashMap<String, usize> = HashMap::new();
        for tracks in seed_radio_candidates {
            for (rank, track) in tracks.into_iter().enumerate() {
                let g_sim = 1.0 / ((rank + 2) as f64).log2();
                *hit_counts.entry(track.id.clone()).or_insert(0) += 1;
                raw_candidates.push((track, g_sim, 1.0));
            }
        }

        while let Some(res) = second_set.join_next().await {
            if let Ok((_kind, tracks, aff)) = res {
                for (rank, t) in tracks.into_iter().enumerate() {
                    let g_sim = 1.0 / ((rank + 2) as f64).log2();
                    *hit_counts.entry(t.id.clone()).or_insert(0) += 1;
                    raw_candidates.push((t, g_sim, aff));
                }
            }
        }

        // Deduplicar e incorporar bonus de co-ocurrencia multi-semilla
        let mut candidate_map: HashMap<String, (VelvaTrack, f64, f64)> = HashMap::new();
        for (t, g_sim, aff) in raw_candidates {
            let hits = hit_counts.get(&t.id).copied().unwrap_or(1);
            let multi_bonus = if hits >= 2 { 0.28 } else { 0.0 };
            let total_g = g_sim + multi_bonus;

            let entry = candidate_map
                .entry(t.id.clone())
                .or_insert((t.clone(), total_g, aff));
            if total_g > entry.1 {
                entry.1 = total_g;
            }
        }

        // Fallbacks
        for (rank, t) in fallback.iter().enumerate() {
            if !candidate_map.contains_key(&t.id) {
                let g_sim = 1.0 / ((rank + 2) as f64).log2();
                candidate_map.insert(t.id.clone(), (t.clone(), g_sim * 0.5, 0.0));
            }
        }

        // Filtrar y rankear
        let mut scored_tracks: Vec<(VelvaTrack, f64)> = Vec::new();
        for (id, (track, g_sim, prop_aff)) in candidate_map {
            if exclude_ids.contains(&id) || recent_10_ids.contains(&id) || is_junk(&track) {
                continue;
            }
            let is_fb = fallback.iter().any(|f| f.id == id);
            let score = profile.score_for_you(&track, g_sim, now_ms, is_fb) + (prop_aff * 0.1);
            scored_tracks.push((track, score));
        }

        scored_tracks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let ordered_tracks: Vec<VelvaTrack> = scored_tracks.into_iter().map(|(t, _)| t).collect();

        let for_you = Self::apply_diversity(&ordered_tracks, 30, &[]);

        // Sección Because Artist
        let because_seed = top_seeds.first();
        let because_artist_name = because_seed.map(|s| s.name.clone()).unwrap_or_default();
        let because_artist_browse_id = because_seed
            .and_then(|s| s.browse_id.clone())
            .unwrap_or_default();

        let mut because_tracks = Vec::new();
        if let Some(seed) = because_seed {
            let filtered: Vec<VelvaTrack> = ordered_tracks
                .iter()
                .filter(|t| {
                    t.primary_artist_id() == seed.id
                        || t.primary_artist_name().eq_ignore_ascii_case(&seed.name)
                })
                .cloned()
                .collect();
            because_tracks = Self::apply_diversity(&filtered, 12, &[]);
        }

        VelvaRecommendationBundle {
            for_you,
            because_artist_name,
            because_artist_browse_id,
            because_artist_tracks: because_tracks,
        }
    }

    pub async fn generate_track_radio(
        &mut self,
        seed: &VelvaTrack,
        events: &[VelvaPlayEventRecord],
        transitions: &[VelvaArtistTransition],
        last_played_ms: HashMap<String, i64>,
        catalog: &VelvaCatalogClient,
    ) -> Vec<VelvaTrack> {
        let profile = VelvaTasteProfile::compute_profile(events, transitions, last_played_ms);
        self.latest_profile = Some(profile.clone());
        let now_ms = Utc::now().timestamp_millis();
        let seed_norm = normalize_track_title(&seed.title);

        let is_junk = |t: &VelvaTrack| -> bool {
            let title = t.title.to_lowercase();
            title.contains("8-bit")
                || title.contains("8bit")
                || title.contains("karaoke")
                || title.contains("sped up")
                || title.contains("slowed")
                || title.contains("nightcore")
                || t.duration_ms > 720 * 1000
        };

        // tokio::join! entre fetch_radio_candidates y fetch_artist_profile
        let radio_fut = catalog.fetch_radio_candidates(&seed.id, 30);
        let artist_browse = seed.artists.first().and_then(|a| a.browse_id.as_deref());
        let profile_fut = catalog.fetch_artist_profile(seed.primary_artist_name(), artist_browse);

        let (radio_res, profile_res) = tokio::join!(radio_fut, profile_fut);

        let radio_tracks = radio_res.unwrap_or_default();
        let artist_profile = profile_res.ok().flatten();

        // 2 artistas relacionados en paralelo
        let mut rel_candidates: Vec<VelvaTrack> = Vec::new();
        let parent_aff = profile
            .artist_scores
            .get(seed.primary_artist_id())
            .copied()
            .unwrap_or(0.7);

        if let Some(prof) = artist_profile {
            let mut join_set = JoinSet::new();
            for rel in prof.related_artists.into_iter().take(2) {
                let cat = catalog.clone();
                join_set
                    .spawn(async move { cat.search_tracks(&rel.name).await.unwrap_or_default() });
            }
            while let Some(res) = join_set.join_next().await {
                if let Ok(tracks) = res {
                    rel_candidates.extend(tracks);
                }
            }
        }

        let mut scored_tracks: Vec<(VelvaTrack, f64)> = Vec::new();

        // Evaluar candidatos de radio
        for (rank, t) in radio_tracks.into_iter().enumerate() {
            if t.id == seed.id || normalize_track_title(&t.title) == seed_norm || is_junk(&t) {
                continue;
            }
            let g_sim = 1.0 / ((rank + 2) as f64).log2();
            let score = profile.score_radio_candidate(
                &t,
                g_sim,
                now_ms,
                Some(seed.primary_artist_id()),
                None,
            );
            scored_tracks.push((t, score));
        }

        // Evaluar candidatos de artistas relacionados
        for (rank, t) in rel_candidates.into_iter().enumerate() {
            if t.id == seed.id || normalize_track_title(&t.title) == seed_norm || is_junk(&t) {
                continue;
            }
            let g_sim = 1.0 / ((rank + 2) as f64).log2();
            let score = profile.score_radio_candidate(
                &t,
                g_sim,
                now_ms,
                Some(seed.primary_artist_id()),
                Some(parent_aff * 0.65),
            );
            scored_tracks.push((t, score));
        }

        scored_tracks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let ordered: Vec<VelvaTrack> = scored_tracks.into_iter().map(|(t, _)| t).collect();

        Self::apply_diversity(&ordered, 26, std::slice::from_ref(seed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::VelvaTrackArtist;

    fn make_event(
        track_id: &str,
        artist_id: &str,
        completion_ratio: f64,
        skipped: bool,
        timestamp: i64,
    ) -> VelvaPlayEventRecord {
        VelvaPlayEventRecord {
            track_id: track_id.to_string(),
            artist_id: artist_id.to_string(),
            artist_name: artist_id.to_string(),
            completion_ratio,
            liked: false,
            playlist_added: false,
            skipped,
            timestamp,
            time_slot: 0,
        }
    }

    fn make_track(track_id: &str, artist_id: &str) -> VelvaTrack {
        VelvaTrack {
            id: track_id.to_string(),
            title: track_id.to_string(),
            artists: vec![VelvaTrackArtist {
                id: artist_id.to_string(),
                name: artist_id.to_string(),
                browse_id: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn dual_memory_kernel_and_continuous_skip_hazard() {
        let now_ms = Utc::now().timestamp_millis();
        let day_ms = 86_400_000_i64;

        let events = vec![
            // Evento reciente vs evento de 45 días (retención ACT-R)
            make_event("t_recent", "a1", 1.0, false, now_ms - day_ms),
            make_event("t_old", "a2", 1.0, false, now_ms - 45 * day_ms),
            // Timestamp futuro / negativo en d_days no debe producir NaN ni explotar
            make_event("t_future", "a3", 1.0, false, now_ms + 5 * day_ms),
            // Skip inmediato (r = 0.0) vs skip tardío (r = 0.8) vs valor fuera de rango / NaN
            make_event("t_skip_early", "a4", 0.0, true, now_ms),
            make_event("t_skip_late", "a5", 0.8, true, now_ms),
            make_event("t_nan", "a6", f64::NAN, true, now_ms),
        ];

        let profile = VelvaTasteProfile::compute_profile(&events, &[], HashMap::new());

        let recent = profile.track_scores["t_recent"];
        let old = profile.track_scores["t_old"];
        let future = profile.track_scores["t_future"];
        assert!(recent > old && old > 0.05);
        assert!(future.is_finite() && future <= 1.0 && future >= recent);

        let early_skip = profile.track_scores["t_skip_early"];
        let late_skip = profile.track_scores["t_skip_late"];
        let nan_skip = profile.track_scores["t_nan"];
        assert!(early_skip < 0.0);
        assert!(late_skip > early_skip);
        assert!(nan_skip.is_finite());
        assert!((nan_skip - early_skip).abs() < 1e-4);
    }

    #[test]
    fn tracks_record_play_counts_and_habituation_dose() {
        let now_ms = Utc::now().timestamp_millis();
        let hour_ms = 3_600_000_i64;

        let events = vec![
            make_event("t1", "a1", 0.9, false, now_ms),
            make_event("t1", "a1", 0.9, false, now_ms - 36 * hour_ms),
            make_event("t1", "a1", 0.1, true, now_ms - hour_ms),
        ];

        let profile = VelvaTasteProfile::compute_profile(&events, &[], HashMap::new());

        assert_eq!(profile.track_play_counts.get("t1").copied(), Some(3));
        // Sólo los 2 eventos no saltados contribuyen: exp(0) + exp(-1) ≈ 1.367879
        let expected_hab = 1.0 + (-1.0_f64).exp();
        let hab = profile.track_habituation_dose.get("t1").copied().unwrap_or(0.0);
        assert!((hab - expected_hab).abs() < 1e-3);
    }

    #[test]
    fn markov_dirichlet_smoothing_and_two_hop_diffusion() {
        let now_ms = Utc::now().timestamp_millis();
        let mut high_ev = make_event("tb", "B", 1.0, false, now_ms);
        high_ev.liked = true;
        let low_ev = make_event("tc", "C", 0.0, true, now_ms);
        let bridge_ev = make_event("td", "D", 0.8, false, now_ms);

        let events = vec![high_ev, low_ev, bridge_ev];
        let transitions = vec![
            VelvaArtistTransition {
                from_artist_id: "A".into(),
                to_artist_id: "B".into(),
                count: 1,
            },
            VelvaArtistTransition {
                from_artist_id: "A".into(),
                to_artist_id: "C".into(),
                count: 1,
            },
            VelvaArtistTransition {
                from_artist_id: "B".into(),
                to_artist_id: "D".into(),
                count: 2,
            },
            // B -> A crea posible ciclo de 2 saltos A -> B -> A que debe evitar auto-lazo
            VelvaArtistTransition {
                from_artist_id: "B".into(),
                to_artist_id: "A".into(),
                count: 1,
            },
        ];

        let profile = VelvaTasteProfile::compute_profile(&events, &transitions, HashMap::new());

        let p_ab = profile.transitions.get(&("A".into(), "B".into())).copied().unwrap_or(0.0);
        let p_ac = profile.transitions.get(&("A".into(), "C".into())).copied().unwrap_or(0.0);
        let p_ad = profile.transitions.get(&("A".into(), "D".into())).copied().unwrap_or(0.0);

        // Dirichlet smoothing favorece a B (alta afinidad) sobre C (baja afinidad) a igualdad de conteo
        assert!(p_ab > p_ac);
        // 2-hop diffusion descubre el puente A -> B -> D
        assert!(p_ad > 0.0 && p_ad < p_ab);
        // No debe haber auto-lazos (A -> A)
        assert!(!profile.transitions.contains_key(&("A".into(), "A".into())));

        // Suma por fila normalizada a 1.0
        let row_a_sum: f64 = profile
            .transitions
            .iter()
            .filter(|((from, _), _)| from == "A")
            .map(|(_, &v)| v)
            .sum();
        assert!((row_a_sum - 1.0).abs() < 1e-6);
    }

    #[test]
    fn groves_thompson_fatigue_and_ucb_exploration() {
        let now_ms = Utc::now().timestamp_millis();
        let hour_ms = 3_600_000_i64;

        let mut profile_low_hab = VelvaTasteProfile::default();
        profile_low_hab.last_played_ms.insert("t1".into(), now_ms - 12 * hour_ms);
        profile_low_hab.track_habituation_dose.insert("t1".into(), 0.5);

        let mut profile_high_hab = VelvaTasteProfile::default();
        profile_high_hab.last_played_ms.insert("t1".into(), now_ms - 12 * hour_ms);
        profile_high_hab.track_habituation_dose.insert("t1".into(), 5.0);

        let track = make_track("t1", "a1");
        let unseen_track = make_track("t_unseen", "a2");

        let score_low = profile_low_hab.score_candidate(&track, 0.8, now_ms, false, None, None);
        let score_high = profile_high_hab.score_candidate(&track, 0.8, now_ms, false, None, None);
        assert!(score_low > score_high);

        // Pista no vista no debe penalizarse ni anularse (p_fat == 1.0)
        let expected_unseen = 0.40 * 0.8 + 0.18 * 1.0;
        let unseen_score =
            profile_high_hab.score_candidate(&unseen_track, 0.8, now_ms, false, None, None);
        assert!((unseen_score - expected_unseen).abs() < 1e-9);

        // LinUCB: pista sin reproducciones obtiene +0.11 vs pista con 99 reproducciones (+0.011)
        let mut ucb_profile = VelvaTasteProfile::default();
        ucb_profile.track_play_counts.insert("t_many".into(), 99);
        let t_zero = make_track("t_zero", "a3");
        let t_many = make_track("t_many", "a4");
        let s_zero = ucb_profile.score_for_you(&t_zero, 0.7, now_ms, false);
        let s_many = ucb_profile.score_for_you(&t_many, 0.7, now_ms, false);
        // Diferencia mínima determinista = 0.11 - 0.011 = 0.099, mayor que jitter max 0.008
        assert!(s_zero - s_many > 0.085);
    }
}
