# Velva Desktop (Rust)

![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)
![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)

Native desktop audio player built in Rust with a modular core (`velva-core`) and desktop UI (`velva-app`).

## Architecture

- **`velva-core`**: Audio playback engine, catalog management, lyrics, sync, and intelligence modules.
- **`velva-app`**: Desktop application shell, media controls, configuration, and player UI.

## Features

- Native Rust audio playback and local catalog indexing
- Synchronized lyrics and metadata support
- Lightweight desktop interface

## Build & Run

```bash
cargo run --release
```

## Security & Privacy

Local media files, `.velva` artifacts, environment files (`.env*`), and secrets are excluded from version control via `.gitignore`.
