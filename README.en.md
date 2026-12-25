<div align="center">

[Русский](README.md) · **English**

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/hero.webp">
  <img src="docs/showcase/hero.gif" width="100%" alt="Yandex Music Rust for Windows, macOS and Linux">
</picture>

**[Version 1.4.0](https://github.com/rnqg/yandex-music-rust/releases/tag/v1.4.0)** · [Install and sign in](#install-and-sign-in) · [What's new](#whats-new-in-137) · [Source code](https://github.com/rnqg/yandex-music-rust/tree/v1.4.0)

<a href="https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust-windows-x64-portable.zip"><img src="docs/showcase/windows.svg" width="32%" alt="Download ZIP for Windows x64"></a>
<a href="https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust-macos-arm64.dmg"><img src="docs/showcase/macos.svg" width="32%" alt="Download DMG for Apple Silicon"></a>
<a href="https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust-linux-x86_64.AppImage"><img src="docs/showcase/linux.svg" width="32%" alt="Download AppImage for Linux x86_64"></a>

[Standalone Windows EXE](https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust.exe) · [SHA-256 checksums](https://github.com/rnqg/yandex-music-rust/releases/latest/download/SHA256SUMS.txt) · [All releases](https://github.com/rnqg/yandex-music-rust/releases)

</div>

# Yandex Music Rust

An independent Yandex Music desktop player for **Windows, macOS and Linux**. Mix songs on the beat, look for original recordings and lyrics, and tune My Wave recommendations.

[AutoMix](#automix) · [Uncensored tracks](#uncensored-tracks) · [My Wave](#my-wave) · [Collection](#collection-and-queue) · [Equalizer](#equalizer) · [Quick actions](#quick-actions)

## What's new in 1.4.0

- Open **Downloads** from the sign-in screen, choose a folder, search local files and listen offline. Stop a download queue after the current track.
- Cycle through 0.75× to 2× playback speeds in settings or Downloads while preserving pitch. Returning to 1× reactivates your selected AutoMix mode.
- Use **Wave** or **Clips** in search. Describe the music you want, or choose a track-based station if the service returns no wave. Videos open in the Yandex Music web player.
- Open **Import** in Downloads, paste up to 200 lines in “Artist — Title” format, review matches and create a private playlist.
- Refine your music preferences in settings or change playlist visibility in a playlist you own. Online features depend on the account and service response.

## What's new in 1.3.7

Choose between two modes in Playback settings. **AutoMix Standard** is on by default and needs no model downloads. **AutoMix Studio** renders several transitions ahead of playback and compares their rhythm, harmony, loudness and vocal overlap. It listens for quiet intros and the ends of vocal phrases when deciding where to mix.

## What's new in 1.3.6

**Windows** can animate My Wave without DirectX 12. Large playlists use less memory, and the **Familiar to you** section on artist pages opens again.

<details>
<summary>All changes in 1.3.6</summary>

- **Background.** The background stays still in Light mode or when system animations are off.
- **Queue.** Liked tracks keep playing past the first eight. Manually queued songs survive shuffling. In My Wave, you can go back and then move forward again.
- **Collection.** Familiar to you opens the artist’s songs and albums in your library. This version fixes syncing likes and switching accounts.
- **Downloads.** The player respects the recording version and your FLAC preference. If a catalog source is down, the player retains its last available data and updates the others.
- **Resources.** Large playlists use less memory. Prefetching stops on pause. Network retries are limited. Press Play to retry.

</details>

_The demos show the 1.3.6 interface, a sample library and example model download messages._

## AutoMix

Open **Settings → Playback → Crossfade** (Настройки → Воспроизведение → Плавный переход). **AutoMix Standard** looks for bar boundaries, aligns beats and hands the bass from one song to the next. Choose **12 or 24 seconds** for longer mixes.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/automix.webp">
  <img src="docs/showcase/automix.gif" width="100%" alt="Selecting a 12-second transition and enabling advanced mixing in version 1.3.6">
</picture>

**AutoMix Studio** is optional. The first time you enable it, the player downloads Beat This!, HTDemucs, YAMNet and Open-Unmix UMX-HQ, about **441 MB** in total. Analysis and separation of vocals, bass, drums and other instruments run on your device. Standard handles transitions while the models load.

If you used the advanced mode before updating, Studio stays enabled and downloads any missing files. Switch to Standard to stop the download.

### Inside a transition

In this example, the first song runs at **115 BPM** and the second at **128 BPM**. Both tempos change gradually while pitch stays constant. By the end, the incoming track is back at 128 BPM. Bass, drums and vocals can change hands at different times.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/mix.webp">
  <img src="docs/showcase/mix.gif" width="100%" alt="A 115 to 128 BPM mix with separate handoffs for bass, drums and vocals">
</picture>

<details>
<summary><strong>How the player chooses a transition</strong></summary>

- Studio compares rhythm, repeated sections, keys and chords. It looks for a gap in the vocals and estimates how much of the intro each entry point would skip.
- It checks up to four transition plans for volume dips and overload. It can swap bass on a downbeat, carry a vocal over a new backing track or fade into an echo.
- If the beat is unstable, Studio can keep the original tempo. Standard takes over if the mix is not ready in time. Consecutive tracks on the same album keep their original transition.

The selected duration is a limit. Choose 3, 6, 9, 12 or 24 seconds. Switching to Standard unloads the models from memory and keeps the downloaded files for next time.

</details>

## Uncensored tracks

**18+ · The demo contains explicit language.**

In the [CUPSIZE album demo](https://music.yandex.ru/album/24720439), the original listing shows only “Вирус”. The built-in catalog restores 11 more tracks to their album positions. The demo opens “лиза, настя” and its lyrics.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/anticensor.webp">
  <img src="docs/showcase/anticensor.gif" width="100%" alt="CUPSIZE album listing before and after restoring missing tracks, followed by explicit lyrics">
</picture>

The bundled catalog contains **2,619 tracks from four sources**. Open **Settings → Playback → Anti-censorship** (Анти-цензура) to refresh the catalog, check its size or turn it off. This feature is on by default and respects your explicit content setting.

- **Albums and playlists.** The player restores songs with known album positions and preserves playlist order and duplicates. If the original is unavailable, it tries the Yandex version. A listing does not guarantee that the source can stream the audio.
- **My Wave.** When a recommendation matches a catalog entry, the player looks for the original recording. Listening history keeps the Yandex track ID.
- **Lyrics.** Full-screen mode highlights timed lyrics as the song plays. You can scroll plain lyrics. If neither the catalog nor Yandex has lyrics, the player checks LRCLIB.
- **Downloads.** The player saves the version you hear. Catalog recordings have “(без цензуры)” in the filename.

## My Wave

Play a song from search to start a station based on that track. You can filter out repeats from the last 24 hours, remixes, live recordings and speed changes. You can also skip collaborations with blocked artists.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/wave.webp">
  <img src="docs/showcase/wave.gif" width="100%" alt="My Wave animation, liking a track and editing recommendation filters">
</picture>

On Windows, DirectX 12 lets the animation follow the display’s refresh rate. On Mac, the player uses Metal. Smooth mode supports up to 120 Hz on compatible displays.

## Collection and queue

Open an artist page and select **Familiar to you** (Знакомое вам) below the popular tracks to see songs and albums from your library. If you start with the popular tracks, playback continues through that artist’s catalog after the fifth song.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/collection.webp">
  <img src="docs/showcase/collection.gif" width="100%" alt="From popular tracks to the artist collection, songs, albums and full-screen queue">
</picture>

## Equalizer

Choose a preset or adjust ten bands by hand. **Frequency** selects the center of the band, **gain** changes its level and **Q** controls its width.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/equalizer.webp">
  <img src="docs/showcase/equalizer.gif" width="100%" alt="Switching from flat EQ to a bass and treble boost and the Rock preset">
</picture>

<details>
<summary>How Q affects the sound</summary>

At the same gain at 1 kHz, a lower Q affects a wider range of neighboring frequencies.

<img src="docs/eq-bandwidth.svg" width="100%" alt="At +6 dB, Q 0.5 affects a wider band than Q 3">

</details>

## Quick actions

Press <kbd>Ctrl</kbd> + <kbd>K</kbd> on Windows or <kbd>⌘</kbd> + <kbd>K</kbd> on Mac. Search for a song, playlist or artist. Leave the search empty for shortcuts to My Wave, your collection and the mini player.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/keys.webp">
  <img src="docs/showcase/keys.gif" width="100%" alt="Opening quick actions with Ctrl+K and selecting the mini player">
</picture>

<details>
<summary>Keyboard shortcuts and playback controls</summary>

| Keys | Action |
| --- | --- |
| ↑ / ↓ | Move the selection |
| Enter | Open an item or play a track |
| Alt + Enter on Windows or ⌥ + Enter on Mac | Play next |
| Esc | Close the menu |

The mini player stays on top of other windows. Select **Expand** (Развернуть) to return to the main window. On Mac, you can use media keys and Control Center. In Settings, you can enable Discord status, choose a download folder and save FLAC tracks when available.

</details>

## Install and sign in

| Platform | Instructions |
| --- | --- |
| Windows 10 and 11 · x64 | Extract the [ZIP](https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust-windows-x64-portable.zip) and open `music-rust.exe`. A [standalone EXE](https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust.exe) is also available. |
| macOS 13+ · Apple Silicon | Open the [DMG](https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust-macos-arm64.dmg), drag **Яндекс Музыка Rust** to **Applications** and launch it from there. |
| Linux · x86_64 · Ubuntu 22.04+ | Download the [AppImage](https://github.com/rnqg/yandex-music-rust/releases/latest/download/music-rust-linux-x86_64.AppImage), allow execution in the file properties and open it. |

Enter the code shown by the player at [ya.ru/device](https://ya.ru/device) and confirm sign-in. Full tracks require Yandex Plus. The player notifies you when an update is available. You can also open **Settings → GitHub releases**.

<details>
<summary>If macOS blocks the first launch</summary>

The app is signed locally. Check the file against the [SHA-256 checksums for the same release](https://github.com/rnqg/yandex-music-rust/releases/latest/download/SHA256SUMS.txt). If you trust the source, dismiss the warning and open **System Settings → Privacy & Security**. Find the app under Security, select **Open Anyway** and confirm. [Apple’s instructions](https://support.apple.com/en-us/102445)

</details>

<details>
<summary>Run the AppImage from a terminal</summary>

```sh
chmod +x music-rust-linux-x86_64.AppImage
./music-rust-linux-x86_64.AppImage
```

</details>

<details>
<summary>Mac measurements for version 1.2.0</summary>

On an Apple M5, version 1.2.0 used 27 MB of disk space. The official Yandex Music app used 325.8 MB. Later releases include a model runtime, so the file size has changed.

| Average CPU usage over 30 seconds | Rust 1.2.0 | Yandex Music 5.128.0 |
| --- | ---: | ---: |
| Collection open, playback paused | 0.8% | 5.0% |
| Collection open, track playing | 46.2% | 48.3% |
| Lyrics open, track playing | 51.3% | 77.6% |

The test measured all processes for each player using Mikhail Krug’s “Владимирский централ”. Another window covered each player in turn. 100% represents one CPU core.

</details>

## Build from source

To reproduce [version 1.4.0](https://github.com/rnqg/yandex-music-rust/tree/v1.4.0), check out the release tag. You need Rust 1.92 or newer. The [build workflow](https://github.com/rnqg/yandex-music-rust/blob/v1.4.0/.github/workflows/build.yml) lists dependencies and commands for each platform.

```sh
git clone --branch v1.4.0 --depth 1 https://github.com/rnqg/yandex-music-rust.git
cd yandex-music-rust
```

<details>
<summary>Windows · EXE</summary>

Install Visual Studio Build Tools with C++ support, Rust for MSVC and LLVM with libclang.

```sh
cargo build --release --locked --target x86_64-pc-windows-msvc
```

The executable is at `target/x86_64-pc-windows-msvc/release/music-rust.exe`.

</details>

<details>
<summary>macOS · DMG</summary>

On an Apple Silicon Mac, install the Xcode Command Line Tools and `dmgbuild==1.6.7`.

```sh
bash tools/macos-dmg.sh ./music-rust-macos-arm64.dmg
```

The player loads fonts and interface assets from the installed Yandex Music app or downloads them from the web player.

</details>

<details>
<summary>Linux · AppImage</summary>

Install the dependencies listed in the Linux job. The AppImage bundles the model runtime.

```bash
(
set -euo pipefail
music_runtime="$(mktemp -d -t music-runtime.XXXXXX)"
rmdir "$music_runtime"
export CARGO_TARGET_DIR="$(mktemp -d -t music-build.XXXXXX)"
trap 'rm -rf "$music_runtime" "$CARGO_TARGET_DIR"' EXIT
bash tools/linux-runtime.sh "$music_runtime"
export ORT_LIB_PATH="$music_runtime/lib"
export ORT_PREFER_DYNAMIC_LINK=1
export LD_LIBRARY_PATH="$ORT_LIB_PATH${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cargo build --locked --release
bash tools/appimage.sh "$HOME/Downloads/music-rust-linux-x86_64.AppImage"
)
```

</details>

---

[Report a bug](https://github.com/rnqg/yandex-music-rust/issues) · [Release history](https://github.com/rnqg/yandex-music-rust/releases) · [GPL-3.0](LICENSE) · [Copyright notices](NOTICE)

This is an independent, noncommercial project. Yandex Music and its trademarks belong to their respective owners.
