# Known limits

- The recording is rendered at its original cell size, cropped to the top-left of the host terminal. Frames are not scaled and there is no scrolling.
- The last host terminal row is reserved for the bottom bar.
- Only asciicast v3 files are accepted.
- The virtual terminal keeps no scrollback; only the visible screen and terminal state are reconstructed.
- Undo and redo store full event sequence clones, with no history size limit.
- Playback speed is tied to the gap setting rather than being an independent control.
- Editing is keyboard-only; there is no mouse support.
- Search is literal, case-sensitive, and non-wrapping across the timeline; it does not support regular expressions, ignorecase/smartcase, or match highlighting. Patterns match logical lines across soft wraps but not across hard newlines. Visual-mode search is limited to the selected time section.
- Search runs synchronously and cannot be cancelled midway through a long scan.
- Cutting writes only to memory until `:w` or `:wq` is used.
- The curl installer supports Linux x86_64 and macOS x86_64/arm64. Windows archives are available on the releases page.
- There is no crates.io package; releases are distributed through the curl installer and GitHub Release archives.
