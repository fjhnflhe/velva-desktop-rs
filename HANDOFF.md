# VELVA DESKTOP — HANDOFF
- **Autonomía 100% directa (Tarea B):** Se eliminó `VELVA_API_BASE_URL` y circuit breaker en `velva-core`. Catálogo y streams resuelven 100% por YouTube InnerTube, letras vía LRCLIB, y `VelvaStreamSource::Primary` se renombró a `Direct`.
- **Handoff Supabase en tiempo real (Tarea A):** Implementado `VelvaPlaybackState` en `models.rs`, `pull_playback_state` / `push_playback_state` con upsert en `supabase.rs`, y `play_resolved_at` con seek previo en `audio.rs`. `velva-app` sincroniza eventos de reproducción, pollea cada 7s o al enfocar, y despliega banner flotante con toma de control precisa.
- **Persistencia local (Tarea C):** `snapshot.json` se almacena y carga automáticamente desde `~/.config/velva/snapshot.json` en cada mutación o sync de biblioteca.
- **Diferenciación tipográfica (Tarea D):** `theme.rs` mapea fuentes del sistema reales (DejaVuSans, LiberationSans, Quicksand, LiberationMono) a `VelvaFontFamily` sin forzar negrita universal.
- **Verificación:** `cargo check --workspace` y `cargo build -p velva-app` superados exitosamente.
- **Ejecución:** `export PATH="$HOME/.cargo/bin:$PATH" && cd ~/velva-desktop-rs && cargo run -p velva-app`
