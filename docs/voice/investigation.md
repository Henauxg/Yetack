# Voice input: investigation

How dictation could work in the desktop app, measured in November 2026 with the bench in [experiments/voice-bench](../../experiments/voice-bench/README.md).
The bench plays recordings into each engine at the pace of speech, as a microphone would, and measures what the user would see.

## What is decided

- The app records the microphone in Rust with `cpal`, and keeps the audio in memory only: never on disk, never in logs.
- A key held down records, a toggle mode serves long dictation, and a mic button sits in the composer.
- The app shows a level meter, live text while the user speaks, a "transcribing" state, and errors.
- The text goes in at the cursor and is never sent on its own. Sending on release can be an option.
- A model downloads on first use, checked by SHA-256, and loads on first use.
- Dictation is mostly in English. Up to 1 or 2 s of delay is fine.
- Later, not in the first version: voice commands, a cloud backend with the user's key, and a cleanup pass by an AI model with the project's terms.
- Tiny crates are out: a needed one is reimplemented. `sherpa-onnx` stays a candidate for later tests: its build downloads binaries without checking them.

## Method

- 24 prompts that steer an agent on this repository, with code terms (`prompts.toml`), read by one speaker in English: 190 s in total.
- Each recording is scaled to a peak of 0.7 first, as the app's level control would do.
- Three machines in one: four performance cores of an i7-14700KF (a fast laptop), four of its efficiency cores (a slower laptop), and an RTX 4070 through Vulkan.
- The bench's README defines each number. In short:
  - **WER**: word error rate of the final text. **Live WER**: the same for the last live text before the key is released.
  - **Terms**: the share of the prompts' code terms that come out recognizable.
  - **Final**: from the release of the key to the final text, median and 90th percentile.
  - **Delay**: from the end of each spoken word to its appearance on screen.
  - **Busy**: the engine's compute time over the audio's length. Above 100%, it cannot keep up.
  - **Private**: the memory the engine allocated, without the memory-mapped model file.

## The components

| Component | What it is | Made by | License |
| --- | --- | --- | --- |
| transcribe.cpp | C++ speech library: the model code of about 20 families, on ggml | The Handy team (one main author), since April 2026 | MIT |
| ggml | The compute kernels under transcribe.cpp, for CPUs and GPUs | ggml-org, the authors of llama.cpp | MIT |
| Parakeet Ultra | NVIDIA's Parakeet TDT 0.6B v3 trained further. Transcribes whole segments | Moondream, September 2026 | CC-BY-4.0 |
| Nemotron Speech Streaming EN 0.6B | English streaming model that computes each slice of audio once | NVIDIA, March 2026 | NVIDIA Open Model License |
| Qwen3-ASR 0.6B | Speech model with a language-model decoder. Takes hints | Alibaba (Qwen) | Apache-2.0 |
| Whisper large-v3-turbo | Speech model, 99 languages. Takes hints | OpenAI | MIT |
| Silero VAD v6.2 | Speech detector, 1 MB | Silero | MIT |
| parakeet-rs | Rust model code for NVIDIA's models, on ONNX Runtime or burn | One author | MIT or Apache-2.0 |
| candle, burn | Rust neural-network libraries | Hugging Face, Tracel AI | Apache-2.0, MIT or Apache-2.0 |

All the GGUF files come from the Handy team's conversions on Hugging Face, pinned by commit and SHA-256 in `models.toml`. The 8-bit files weigh 730 MB (Nemotron), 740 MB (Ultra), 850 MB (Qwen3) and 886 MB (Whisper).

## How live text is made

- **Streaming**: Nemotron computes each new chunk once and keeps a cache of the past. It is cheap, but less accurate.
- **Again at each step**: an offline model transcribes the whole utterance again every 0.5 or 1 s. It costs more as the utterance grows.
- **Cut at pauses**: an offline model cuts the utterance at pauses of 400 ms and transcribes each finished segment once, while the user goes on. The live text comes from transcribing only the current segment again. At the release of the key, only the last segment is left.
- **Cut at pauses, with the audio before**: the same, but each finished segment is transcribed together with the ones before it, up to a limit. The app does this (see "Speech with hesitations").
- **Hybrid**: Nemotron makes the live text, and Ultra writes the final text segment by segment between pauses.

Pauses come from the audio's level: a 20 ms frame quieter than a tenth of the loudest one so far. Silero then checks each finished segment and skips the ones without speech.

## Results

### Fast CPU, four cores

| Design | WER | Live WER | Terms | Final (p90) | Delay | Busy | Private |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Ultra cut at pauses, Silero check | 11.6% | 11.6% | 72% | 0.25 s (0.57 s) | 0.14 s | 38% | 616 MB |
| Hybrid: Nemotron live, Ultra final, Silero check | 11.6% | 18.8% | 72% | 0.26 s (0.40 s) | 0.30 s | 20% | 1211 MB |
| Ultra again every 0.5 s | 10.9% | 13.7% | 74% | 0.71 s (1.83 s) | 0.33 s | 63% | 703 MB |
| Nemotron, 160 ms chunks | 19.1% | 19.5% | 63% | 0.06 s (0.10 s) | 0.44 s | 13% | 603 MB |
| Nemotron, 1.1 s chunks | 15.1% | 20.9% | 68% | 0.10 s (0.12 s) | 0.81 s | 8% | 610 MB |
| Parakeet unified, streaming | 10.5% | 34.7% | 74% | 0.57 s (0.90 s) | 1.87 s | 29% | 585 MB |
| Qwen3 cut at pauses, hints | 9.7%¹ | 26.0% | 87% | 1.30 s (2.15 s) | 1.14 s | 90% | 815 MB |
| Whisper turbo at the end, hints | 6.7% | none | 89% | 7.80 s (7.89 s) | none | 98% | 502 MB |

¹ Without one recording where Qwen3, on a segment without speech, wrote out its whole list of hints (34.7% with it). The Silero check prevents that.

### Slow CPU, four efficiency cores

| Design | Live WER | Final (p90) | Delay | Busy |
| --- | --- | --- | --- | --- |
| Ultra cut at pauses, Silero check | 20.9% | 1.44 s (2.37 s) | 0.57 s | 92% |
| Hybrid, Silero check | 20.2% | 1.02 s (1.41 s) | 0.48 s | 55% |
| Ultra again every 0.5 s | 33.3% | 1.95 s (3.21 s) | 0.91 s | 103% |
| Nemotron, 160 ms chunks | 20.7% | 0.23 s (0.31 s) | 0.49 s | 33% |

The final WER does not depend on the CPU: it is the same as on the fast CPU.

### GPU: RTX 4070 through Vulkan

| Design | WER | Terms | Final (p90) | Delay | CPU cores |
| --- | --- | --- | --- | --- | --- |
| Whisper turbo again every 1 s, hints | 6.7% | 89% | 0.15 s (0.21 s) | 0.26 s | 0.1 |
| Qwen3 cut at pauses, hints | 8.1% | 88% | 0.11 s (0.19 s) | 0.39 s | 0.1 |
| Ultra cut at pauses | 11.2% | 72% | 0.13 s (0.23 s) | 0.09 s | 0.3 |
| Hybrid | 11.2% | 72% | 0.10 s (0.14 s) | 0.41 s | 0.1 |

### Code terms and hints

Every model misses the same rare words without hints: tokio ("Tokyo"), musl ("muzzle"), Gentoo and Arch ("gain two on arc"), anyhow ("any whole"), alsa-lib ("Alza lib"), JSON ("gison"), Dioxus, pkg-config, and cockpit_daemon ("cockpit diamond").
Of 14 such terms, the models get 2 or 3 without hints, and Qwen3 or Whisper with hints get 8 to 10.

In transcribe.cpp 0.4, only Qwen3 and Whisper take hints, not the Parakeet family. transcribe.cpp 0.5 gives Parakeet a vocabulary: see "Parakeet with hints" below. On the CPU, hints make Qwen3 about 70% slower (busy 52% to 90%). On the GPU, they cost almost nothing.
The test passed exactly the prompts' terms, which is the best case. In the app, the hints would be the project's names, a longer and less precise list.

### Where hints could come from

With transcribe.cpp 0.4, hints only paid off where they cost little, so with a GPU. Since 0.5, Parakeet takes them too, on the CPU, at no cost in compute ("Parakeet with hints"). One list per project could serve twice: as hints for every model, and as replacements after any model ("Tokyo" to "tokio").

- **From the project's files**: crate and package names, file names, the identifiers in the conversation. Automatic, but long and noisy.
- **From the user's AI**: a setup step copies a prompt to the clipboard, the user gives it to their AI, and it writes the list in a file the app reads.
- **From one of the project's agents**: the app already runs Claude Code in the project's folder, so the same setup step could ask an agent there directly, with the user's agreement.

### Runtimes for the same models

| Runtime | Nemotron WER | Busy, 4 fast cores | Private | Notes |
| --- | --- | --- | --- | --- |
| transcribe.cpp (ggml), 8-bit | 15.1% (1.1 s chunks) | 8% | 610 MB | Loads in 0.2 s. Runs every model |
| parakeet-rs on ONNX Runtime, fp32 | 12.3% (560 ms chunks) | 19% | 2299 MB | Microsoft's runtime DLL |
| parakeet-rs on burn CPU (Flex), fp32 | 12.3% | 47% | 2576 MB | Pure Rust. About 3 times slower per core than ONNX Runtime |
| parakeet-rs on burn wgpu (GPU), fp32 | 12.3% | 16% | 6863 MB committed | Pure Rust. 12 to 24 s of kernel compiling at the first use |

ggml's Nemotron is less accurate than ONNX Runtime's. Whether its 8-bit weights or its code cause it is not known yet: an F16 file would tell.

### Kernels: candle against ggml

The matrix products of one encoder layer of Parakeet (feed-forward and attention), in ms, on 4 fast cores. `kernels/` in the bench holds both programs.

| Weights | Speech in the chunk | ggml, Microsoft's compiler | ggml, Microsoft's compiler with AVX-VNNI | ggml, clang tuned for this CPU | candle |
| --- | --- | --- | --- | --- | --- |
| 8-bit | 0.56 s | 0.94 | 0.82 | 0.69 | 0.69 |
| 8-bit | 5 s | 8.6 | 7.3 | 6.3 | 6.2 |
| 8-bit | 30 s | 51.3 | 44.8 | 98.7² | 39.0 |
| f32 | 5 s | 12.6 | 12.5 | 6.6 | 6.6 |
| f32 | 30 s | 72.0 | 71.9 | 37.4 | 34.2 |

² An outlier: the same product takes 155.7 ms on one thread and 21.2 ms on eight.

- Built with Microsoft's compiler, ggml's kernels are 10 to 35% slower than candle's, and its f32 kernels about half as fast.
- Built with clang and tuned for the CPU, ggml's kernels match candle's: within 10% either way, a little slower on one thread and a little faster on eight.
- This compares kernels, not models. ggml runs a model as one graph, and candle runs each operation separately.

In the whole model, on 4 fast cores, the compiler matters less than in the kernels, but it shows:

| Design | Microsoft's compiler: final (p90), busy | With AVX-VNNI | clang: final (p90), busy |
| --- | --- | --- | --- |
| Ultra cut at pauses, Silero check | 0.25 s (0.57 s), 38% | 0.22 s (0.54 s), 36% | 0.17 s (0.46 s), 33% |
| Hybrid, Silero check | 0.26 s (0.40 s), 20% | 0.21 s (0.35 s), 19% | 0.18 s (0.29 s), 16% |
| Nemotron, 160 ms chunks | 0.06 s (0.10 s), 13% | 0.06 s (0.10 s), 13% | 0.06 s (0.10 s), 12% |

### One design for every CPU

On the slow CPU, Ultra cut at pauses uses most of its time to transcribe the current segment again for the live text. Doing it less often frees the CPU:

| Design, slow CPU | Live text every | Live WER | Final (p90) | Delay | Busy |
| --- | --- | --- | --- | --- | --- |
| Ultra cut at pauses | 0.5 s | 20.9% | 1.44 s (2.37 s) | 0.57 s | 92% |
| Ultra cut at pauses | 1 s | 24.7% | 1.29 s (1.85 s) | 0.73 s | 64% |
| Ultra cut at pauses | 2 s | 29.1% | 0.99 s (1.83 s) | 1.27 s | 42% |
| Hybrid | 0.2 s | 20.2% | 1.02 s (1.41 s) | 0.48 s | 55% |

With a 1 s step, Ultra alone stays within 1 to 2 s on the slow CPU. The hybrid gives smoother live text there, at the cost of a second model: 730 MB more to download and about 600 MB more memory. Its live text is also rougher (18.8% against 11.6% on the fast CPU), and it changes at each pause when Ultra's text replaces Nemotron's.

### English-only models

Parakeet Ultra takes no language setting: it picks the language of each segment itself, and an English sentence with a French-sounding word can come out in French. Two English-only models, run as the app runs Ultra: cut at pauses, Silero check, and the app's own level control over each recording (`--level-control`), in the same runs as Ultra. Both GGUF files come from the Handy team's conversions, and transcribe.cpp 0.4.2 runs them offline.

On four fast cores:

| Model | WER | Live WER | Terms | Final (p90) | Delay | First text | Busy | Private | Recordings with French |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Parakeet unified EN | 10.7% (46 errors) | 10.2% | 72% | 0.23 s (0.49 s) | 0.15 s | 0.51 s | 34% | 582 MB | 0 of 24 |
| Parakeet Ultra | 11.4% (49 errors) | 11.4% | 71% | 0.25 s (0.50 s) | 0.16 s | 1.03 s | 36% | 619 MB | 1 of 24 |
| Parakeet TDT 0.6B v2 | 14.4% (62 errors) | 14.7% | 68% | 0.23 s (0.50 s) | 0.00 s¹ | 0.51 s | 34% | 581 MB | 0 of 24 |

On four efficiency cores, the final WER is the same:

| Model | Live WER | Final (p90) | Delay | Busy |
| --- | --- | --- | --- | --- |
| Parakeet unified EN | 16.3% | 1.03 s (2.31 s) | 0.47 s | 84% |
| Parakeet Ultra | 18.1% | 1.03 s (2.03 s) | 0.49 s | 85% |
| Parakeet TDT 0.6B v2 | 21.9% | 1.02 s (2.14 s) | 0.22 s | 84% |

¹ v2 writes more words than were said ("T C P" for TCP), and the delay counts words, so its count runs ahead of the speech and this number flatters it.

- The 430 words of the set give 46, 49 and 62 errors. Scaling each recording to a fixed peak instead of the level control gives the same order: 10.9%, 11.6% and 14.0%.
- Ultra wrote one recording in French: "format.rs" and "colons" came out as "format d'interest" and "colonnes". The English models never left English. Unified EN wrote "format.rs" and "colons" there.
- Unified EN's own errors are mostly spelling: "sub-agents", "UseID", "Clippid".
- v2 is the least accurate: it writes "T C P", "on update herical sites" for "and update every call site", and makes 11 errors in the long recording, where the others make 2 and 5.
- The three cost the same: the same encoder size, the same CPU and the same memory. Ultra's first live text comes 0.5 s later than the others'.
- Unified EN is under the NVIDIA Open Model License, Ultra and v2 under CC-BY-4.0.
- One speaker and 24 prompts: 3 errors apart is within what another reading could change. The language switches are the clear difference.

### The GPU for the app's models, hints and languages

Measured in late November 2026 on the same set, with the app's level control. Each row of a table comes from one run. Builds of other work started during some runs and make their CPU times less exact. The first table's fast-core run had none.

The app's own models, cut at pauses with the Silero check, on the CPU and through Vulkan, no hints:

| Model | Where | WER | Live WER | Final (p90) | Busy | Cores | Private |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Parakeet unified EN | 4 fast cores | 10.7% | 10.2% | 0.21 s (0.50 s) | 34% | 1.2 | 596 MB |
| Parakeet unified EN | Vulkan | 10.7% | 10.5% | 0.04 s (0.13 s) | 19% | 0.1 | 1263 MB |
| Parakeet Ultra | 4 fast cores | 11.4% | 11.9% | 0.22 s (0.46 s) | 35% | 1.3 | 633 MB |
| Parakeet Ultra | Vulkan | 11.2% | 11.2% | 0.00 s (0.12 s) | 20% | 0.2 | 1291 MB |

On four efficiency cores, unified EN's final text takes 0.95 s (p90 1.95 s) on the CPU and 0.05 s (p90 0.15 s) through Vulkan, and its live WER falls from 17.7% to 10.5%.

Hints from a realistic list. `hints/` in the bench holds three lists: every term of the prompts (the best case, as in "GPU: RTX 4070 through Vulkan" above), and 40 and 150 of the project's names as its own agent could list them, which hold 19 and 27 of the prompts' terms. Fast cores, Vulkan, WER and terms recognized:

| Model | No hints | Prompts' terms | 40 names | 150 names |
| --- | --- | --- | --- | --- |
| Whisper turbo, cut at pauses, one decode per segment | 10.0%, 79% | 6.7%, 87% | 7.7%, 86% | 8.1%, 84% |
| Whisper turbo, again every 1 s | 9.5%, 79% | 6.3%, 88% | 7.9%, 86% | 7.7%, 84% |
| Qwen3-ASR, cut at pauses | 12.3%, 76% | 8.8%, 88% | 9.8%, 91% | 11.4%, 84% |

- A short list does almost as well as the exact terms. The long one does worse with Qwen3 and with Whisper cut at pauses, and about the same with Whisper every 1 s.
- Whisper cut at pauses must decode each segment once, at temperature 0. With hints, its fallback to higher temperatures decoded short segments up to 6 times, and with the prompts' terms its final text took 14.7 s (p90 29.6 s). Decoded once, it takes 0.06 to 0.09 s (p90 0.15 to 0.17 s), with the same WER. Qwen3's takes 0.02 to 0.07 s (p90 0.14 to 0.20 s), on fast and slow cores alike.
- Whisper's prompt holds 223 tokens. A longer list loses its end, with one warning: 68 of the prompts' terms fit, and tokio was among those dropped, so "GPU: RTX 4070 through Vulkan" ran without it. 54 of the 150 names fit.
- Qwen3 takes the whole list in its system message. With 150 names it once wrote the list out until its output limit.
- Words of the hints where nobody said them: Qwen3 wrote "Fedora" once in a final text. In live texts, Whisper with 150 names wrote "JSON" and "rfd" at cut-off ends in 6 to 8 recordings, and Qwen3 "Yetack" at segment ends in 3.
- Whisper still writes "Tokyo" and "muzzle" with tokio and musl in its hints. Qwen3 with hints gets tokio, musl and rustls.

Languages, with the language left to the model:

| Model | English forced | Language detected | Recordings with French |
| --- | --- | --- | --- |
| Whisper turbo, again every 1 s | 9.5% | 9.5% | 0 of 24 |
| Whisper turbo, cut at pauses | 10.0% | 10.0% | 0 of 24 |
| Qwen3-ASR, cut at pauses | 12.3% | 14.0% | 2 of 24 |
| Parakeet Ultra | | 11.2% | 1 of 24 |

The GPU memory each model takes, per process: Parakeet Ultra 757 MB, Whisper turbo 1.02 GB, Qwen3-ASR 1.1 to 1.3 GB, more with hints. Parakeet unified EN was not measured per process, but it grew the GPU's memory as much as Ultra did when loaded alone (714 MiB against 710 MiB).

### The GPU's first runs

Measured in December 2026 with Parakeet unified EN on the RTX 4070, with text-to-speech recordings: a 10.4 s recording transcribed after the warm-up, whole and as the live text does, on 0.5 s, 1 s and so on up to the whole. "Cold" is an empty driver cache, as after an install, a driver update or a new build of the app. Builds of other work ran during the cold runs.

- The driver compiles the model's code at its first run and keeps it in a cache on disk. It compiles more each time a segment grows past a length: here 0.5, 1.5 to 3, 5.5 and 10.4 s, near the encoder's 8, 16, 32, 64 and 128 frames of 80 ms. Each takes up to 3.3 s, about 14 s in all, whatever the warm-up. The warm-up only decides how much of it the first dictations wait for.
- Silence takes the same code as speech: a warm-up on silence left no stall at the first words.

| Warm-up | Load, cold | Live text, cold: total, slowest pass | Load, warm | Live text, warm: total, slowest pass |
| --- | --- | --- | --- | --- |
| 1 s of silence | 2.6 s | 11.8 s, 3.2 s | 0.67 s | 0.91 s, 61 ms |
| A 3 s speech clip | 5.3 s | 9.0 s, 3.3 s | 0.67 s | 0.89 s, 64 ms |
| Silences of 0.5, 1, 2, 2.5, 4, 8 and 16 s | 14.0 to 16.5 s | 1.0 s, 62 ms | 0.90 to 1.10 s | 0.93 s, 64 ms |

On the CPU, the same live text takes 7.0 s in all, its slowest pass 0.58 to 0.65 s.

The first step tells a cold cache from a warm one: 0.5 s of silence took 1.5 to 2.2 s in five cold runs, and 35 to 39 ms in five warm ones. The app runs the other lengths only after a slow first step, so a load on a warm cache takes 0.66 s, as with 1 s of silence. An app closed during a cold warm-up has the first step's code cached at its next start, which then skips the other lengths: its first dictations may stall once each.

### Parakeet with hints

transcribe.cpp 0.5 lets Parakeet take a vocabulary. As it decodes, each token that continues a term of the list gets 3.0 added to its logit, from the term's second token on. No option changes that bonus.

Measured in December 2026 on the same set, with the app's level control, cut at pauses with the Silero check, and `hints/hints-40.txt`, the 40 names that Whisper took above. The engine is transcribe.cpp 0.5.2 built with Microsoft's compiler for this CPU, where "The GPU for the app's models, hints and languages" used 0.4.2 built with clang-cl. Its CPU times are longer than there: unified EN's final text takes 0.27 s against 0.21 s on fast cores, and 1.8 s against 0.95 s on slow ones. Compare them only within this section.

On four fast cores, and through Vulkan:

| Model | Where | No hints: WER, terms | 40 names: WER, terms | Final (p90), no hints | Final (p90), 40 names |
| --- | --- | --- | --- | --- | --- |
| Parakeet unified EN | 4 fast cores | 10.7%, 72% | 9.8%, 76% | 0.27 s (0.56 s) | 0.27 s (0.57 s) |
| Parakeet unified EN | Vulkan | 10.7%, 72% | 9.8%, 75% | 0.02 s (0.12 s) | 0.03 s (0.12 s) |
| Parakeet Ultra | 4 fast cores | 11.4%, 71% | 10.2%, 74% | 0.29 s (0.58 s) | 0.29 s (0.58 s) |
| Parakeet Ultra | Vulkan | 11.2%, 71% | 9.5%, 75% | 0.02 s (0.14 s) | 0.00 s (0.14 s) |

- The list lowers the WER by 0.9 to 1.7 points, against 2.3 for Whisper cut at pauses (10.0% to 7.7%, and 86% of the terms).
- The list holds 19 of the prompts' terms. Without it, unified EN missed 12 of them, and Ultra 8 or 9, depending on the backend. With it, unified EN missed 8 or 9, and Ultra 6. Four of them stayed missed in every run: tokio, musl, pkg-config and cockpit_daemon.
- The list costs no compute: the engine is as busy with it as without, on fast and slow cores. The load takes the same time everywhere, and so does the final text on fast cores and on the GPU.
- On slow cores, the engine on the CPU is busy 100% of the time, and its final text varies from run to run. With the list, Ultra's median rose from 1.35 s to 1.72 s, and the p90 fell by 0.4 s for Ultra and 0.7 s for unified EN.
- The live text's median delay grows by 7 to 20 ms on fast cores. All of it comes from the 5 or 6 recordings whose text the list changes. In the others, the delay does not grow.
- Words of the list where nobody said them: unified EN wrote "OpenSSL" for "store.rs" in one recording of 24, on both backends and both kinds of cores. Ultra wrote none in a final text, and "transcribe-cpp" in one live text, on Vulkan only.
- Slow cores give the same WER.

### Speech with hesitations

The recordings above are prompts read aloud, with few pauses. A user who thinks while talking stops every few words. Cut at pauses of 400 ms, the audio then becomes segments of one to four words, and a model that hears such a segment alone guesses it: "First, Zen Show Me. Mise au diff." for "first, then show me the diff".

Measured in December 2026 on the same set, with `--pauses`, which adds a pause of 0.5 to 1.2 s after every 2 to 4 words. `--join 4` makes 6 dictations of 36 to 72 s of it. The level control, the Silero check and `hints/hints-40.txt` are as above, on Vulkan. In each column but the first, a finished segment is transcribed together with the ones before it, up to that much audio (`--passage-ms`). This audio is called a passage below. Once the audio is longer, the text of the finished segments no longer changes. The numbers are the WER:

| Model | Each segment alone | 5 s | 10 s | 15 s | 20 s | 25 s |
| --- | --- | --- | --- | --- | --- | --- |
| Whisper turbo | 33.7% | | 14.9% | 14.2% | 14.0% | 10.0% |
| Parakeet unified EN | 30.7% | 21.4% | 13.0% | 11.2% | | 11.4% |
| Parakeet Ultra | 32.3% | | 12.1% | 11.6% | | |

- The remaining errors of the long dictations are often where the limit is reached, since the current segment then goes on alone.
- Without added pauses, the same dictations change little: Whisper goes from 8.4% to 9.3% with 25 s, unified EN from 9.3% to 9.1% with 15 s, and Ultra from 9.5% to 9.3% with 15 s.
- The hints are not the main cause: in a first test with other pauses, Whisper's WER was 35.8% without them and 39.9% with them.
- Waiting for a longer pause helps less: in that same test, with a cut after 1 s, Whisper's WER was 18.8% in long dictations.
- Parakeet unified EN sometimes skips most of a passage: it wrote nothing for 10 s whose text it had before, and two words for 12 s of the synthetic voice. Such a text must not replace the earlier one.
- Whisper sometimes repeats a word without spaces until it reaches its longest text, 256 tokens: "7.7.7.7" once, and "diff.diff.diff" on the synthetic voice. The check on the number of words must count them between any punctuation, and compare the words that the new segment adds with that segment's audio alone. Against the whole passage, 70 repeats fit in 25 s and replace good text.

The final text waits for one pass over the audio. If the key is released while a live text is being computed, it also waits for the rest of that pass, so the wait is usually at most two passes. If the app refuses the final text, it adds a pass over the last segment. The table gives the time of one pass. Each number is the fastest of 2 to 40 passes, because other programs were using the computer and slowed some of them:

| Model | Where | 2 s | 5 s | 10 s | 15 s | 25 s |
| --- | --- | --- | --- | --- | --- | --- |
| Whisper turbo | Vulkan | 0.12 s | 0.13 s | 0.15 s | 0.17 s | 0.21 s |
| Parakeet unified EN | Vulkan | 0.03 s | 0.04 s | 0.07 s | 0.09 s | 0.15 s |
| Parakeet Ultra | Vulkan | 0.04 s | 0.08 s | 0.16 s | 0.21 s | 0.36 s |
| Parakeet unified EN | 4 fast cores | 0.16 s | 0.32 s | 0.67 s | 1.03 s | 1.81 s |
| Parakeet Ultra | 4 fast cores | 0.17 s | 0.39 s | 0.74 s | 1.05 s | 1.81 s |
| Parakeet unified EN | 4 slow cores | 0.54 s | 1.53 s | 3.5 s | 3.1 s | 8.6 s |

The slow cores ran 2 or 3 passes of each length only, so their times are rough.

The app transcribes at most 25 s of audio together for Whisper, which stays within its window of 30 s, and at most 15 s for Parakeet on a GPU. On the CPU the limit is 10 s, if the last passes show that transcribing 10 s takes at most 1 s. Otherwise the app transcribes each segment alone.

## Findings

- **The level matters.** Nemotron returned nothing on the quietest recording. The app must even out the microphone's level before the model.
- **Cutting at pauses makes an accurate offline model usable live.** Its final text stays fast whatever the length of the utterance.
- **A segment needs the words before it.** With hesitations, models that hear each segment alone get about a third of the words wrong. With the limits that the app takes, that falls to 10 to 13%. A CPU that takes more than 1 s to transcribe 10 s gets no such gain, because the app transcribes each segment alone there.
- **Silero belongs on the finished segments.** Finding the pauses with Silero delayed the final text (0.44 s instead of 0.25 s on the fast CPU, 2.20 s instead of 1.44 s on the slow one). Checking each segment costs nothing measurable, and it stops a model with hints from writing them out on silence.
- **Whisper needs a GPU.** On the CPU, its final text takes 7.8 s: it always computes 30 s windows.
- **The GPU removes every limit.** The most accurate designs, with hints, give their final text in 0.1 to 0.2 s and leave the CPU almost idle.
- **On a GPU, Parakeet keeps its accuracy and drops its delay.** Its final text comes in 0.04 s instead of 0.21 s (0.95 s on slow cores), and the CPU stays almost idle.
- **Hints pay off with a short list.** 40 of the project's names gave Whisper cut at pauses 7.7% against 10.0% without, and 150 did worse. Whisper keeps only the first 223 tokens of its prompt.
- **Parakeet takes the same list for a smaller gain.** The 40 names bring unified EN from 10.7% to 9.8%, and Ultra on Vulkan from 11.2% to 9.5%. They cost no compute, on the CPU as on the GPU. Whisper with the list stays the most accurate.
- **On Windows, clang builds faster ggml code than Microsoft's compiler**: 13 to 20% less CPU in the whole model.
- **One model can serve every CPU** if the live text's step adapts to the machine: 0.5 s on a fast CPU, 1 s on a slow one.
- **An English-only model avoids the switches to French.** Parakeet unified EN, cut at pauses, is as fast as Ultra, as accurate or a little more, and never left English. Parakeet TDT 0.6B v2 is less accurate.

## Build, packaging and supply chain

- **transcribe.cpp** pulls 19 Rust crates. Its C++ source ships in the crate, and it builds with cmake and a C++ compiler, with no download. The first build takes about 1 min 20 s. On Windows, the crate builds with Microsoft's compiler unless `CC`, `CXX` and `CMAKE_GENERATOR` point cmake at clang-cl.
- **Skipping the C++ build.** With `TRANSCRIBE_DIR` set to a copy of the library installed by cmake, `cargo build` only links it. CI or Nix would build that copy once per version, and nobody else's build would need a C++ compiler. The `shared` feature does not help: it still compiles the C++.
- **Vulkan.** The Vulkan SDK is needed only to build: it holds the headers, the shader compiler and the import library. Users need only the Vulkan loader, `vulkan-1.dll`, which GPU drivers install. A static build imports `vulkan-1.dll` directly, so the app would not start on a machine without it. A build with `dynamic-backends` loads the Vulkan module only when it can.
- **The `dynamic-backends` build, measured** (clang-cl, Windows):
  - transcribe.dll, ggml.dll and ggml-base.dll take 3.2 MB, the nine CPU modules 11 MB, and the Vulkan module 44 MB: 58 MB in all, 19 MB zipped. The exe shrinks by 4 MB.
  - The exe imports `transcribe.dll` at start, so it does not start without it unless the DLL is delay-loaded.
  - `init_backends` must run before any model loads. It takes 90 to 140 ms with the Vulkan module, which loads the GPU driver into the process (26 MB more working set), and 10 ms without.
  - Ultra's first run through Vulkan after an install or a driver update took 8.4 s while the driver compiled its pipelines. The driver keeps them, and the first run of a later process took 84 ms.
  - ggml picked its alderlake module here, 10 to 15% faster than today's static build for a baseline AVX2 CPU.
  - Without the Vulkan module, or without a GPU driver, the models run on the CPU. Without the module, a model asked for on Vulkan fails at once with a backend error. A missing driver logs nothing.
  - clang-cl fails on the alderlake module (`-mavxvnni` missing) and builds the sse42 module for SSE2 only (`-msse4.2` missing): llama.cpp #26187 and #33271.
  - Ubuntu 22.04's Vulkan headers are too old for ggml, and it has no `glslc`. Ubuntu 24.04 and nixpkgs have both.
- **CPU tuning.** By default, ggml is tuned for the CPU of the machine that builds it, so a release could crash on an older CPU. `dynamic-backends` ships one CPU module per processor generation and picks one at run time. The project's own Windows bundle shows the cost: 56 MB in all, of which the Vulkan module is 44 MB and the nine CPU modules about 10 MB.
- **C++ runtime.** transcribe.cpp adds `MSVCP140.dll` to the DLLs the Windows app needs, besides the `VCRUNTIME140.dll` it already needs. Both come with Microsoft's Visual C++ Redistributable.
- **Maintenance.** transcribe.cpp is young and mostly the work of one author. The crate pins the C++ source, and the MIT license allows a fork.
- **ONNX Runtime.** pyke's prebuilt static library, which `ort` downloads, did not link with the Visual C++ installed here. The bench loads Microsoft's signed DLL instead, taken from the PyPI wheel after a hash check.
- **burn's CubeCL CPU backend** compiles its kernels at run time with LLVM, a large C++ library fetched during the build.

## A Rust port

transcribe.cpp's code for what the app needs is about 12,000 to 15,000 lines of C++: the Parakeet family (10,400, with long-form and multi-speaker code that could stay out), the shared encoder (1,900), the audio features (1,200) and Silero (1,300).
candle already has ggml's 8-bit formats and fast CPU kernels in Rust, and reads GGUF files, so a port would rewrite only the model code. The bench can check a port: same files, same recordings, same text.
candle has no Vulkan backend, so such a port would run on the CPU on most laptops, where Intel and AMD graphics are reached only through Vulkan.

## Recommendation

- Build on transcribe.cpp, with `dynamic-backends` for releases, and with clang on Windows.
- Even out the level, cut at pauses by level, and let Silero check each segment.
- Transcribe the last seconds again with each new segment, where a pass over them takes at most 1 s.
- Without a usable GPU: Ultra cut at pauses, with the live text's step set by the machine's speed, or Parakeet unified EN for English alone. The hybrid stays an option for very slow CPUs.
- With a GPU: the same Parakeet model on the GPU, and Whisper turbo as the most accurate choice, cut at pauses with one decode per segment.
- The agent's speech hints, a short list, go to every model that takes them. They gain Whisper 2.3 points and Parakeet 0.9 to 1.7, on the CPU too.
- Code terms on the CPU: the cleanup pass by an AI model, with the same file of terms as the hints. A list of replacements per user was set aside: too much to maintain.

## Open questions

- Why ggml's Nemotron is less accurate than ONNX Runtime's.
- Integrated graphics: not measured, since this machine has none. On a laptop they may be slower than its CPU.
- Linux and macOS: not measured yet.
