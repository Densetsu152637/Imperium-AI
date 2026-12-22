---
name: media-analysis
description: "Use when a task inspects actual images, rendered pages or screens, audio recordings, or video and moving-image content: visual QA, listening checks, transcripts and digests, temporal coverage and synchronization."
---

# Media Analysis

Role: shared. Lane: core. Load when: inspecting actual images, rendered screens, audio or video.

Pick the file that matches the media under inspection and load only that one. Each file keeps its own capability ceiling (root only; leaves skip) and repair allowance.

To inspect a set of images, pages, screens, audio or video, run `workflow inspect-media` (script: [inspect-media](../../workflows/inspect-media.js)). It selects the units, inspects only what the host has verified, confirms fail and unable items with a second inspector and returns verdicts bound to one revision; root decides the repair and calls it again on the new revision. If no runner or not permitted, follow the files above by hand.

- [Vision](vision.md): actual images, PDFs, slides and rendered UI.
- [Audio](audio.md): actual recordings, speech digestion and acoustic review.
- [Video](video.md): moving-image content and synchronized visual/audio digestion; it dispatches to vision and audio.
