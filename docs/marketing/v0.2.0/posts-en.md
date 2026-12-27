# English Post Drafts — Slicenv 0.2.0

> Status: **drafts for v0.2.0**. Do not publish until the release is live and a real recording of `3D Builds → Slicenv → tweak → replace part` is ready (see [checklist.md](checklist.md)).

---

## 1. Show HN

### Title
`Show HN: Slicenv 0.2.0 – From Claude 3D Builds straight to your print plate`

### First comment (author)

From Claude 3D Builds straight to your print plate.

Claude 3D Builds (Anthropic's beta for paid Pro, Max, and Ultra plans) lets you build a 3D model in a conversation. Without Slicenv, every revision means downloading a 3MF and opening it in your slicer yourself.

**Slicenv 0.2.0 works with Claude 3D Builds (Experimental).** Claude sends the model to Slicenv on your computer, lays parts out on plates, sets the numeric print settings you ask for, slices with your installed OrcaSlicer or Bambu Studio engine, and inspects the rendered plate and individual layers. When you change one part, only that part is replaced — the rest of your layout and settings stay put. A slice made by Claude becomes the window's slice, ready for you to review.

Only you can print. Editing from the chat is off until you allow it: when you connect, you choose **View and slice** or **View, slice and edit**, and you can toggle editing or disconnect at any time. Claude has no printer commands, does not see file paths or printer details, and cannot read or change custom G-code.

Setup takes no account:
1. Turn on the connection in Slicenv (**Claude and other AI** → **Claude 3D Builds**).
2. Add `https://mcp.slicenv.borys.app/mcp` as a custom connector in Claude (or install the plugin from `arximus88/slicenv`).
3. Enter the one-time code from Slicenv and confirm the matching two-digit number in the app.

On Linux and Windows, Slicenv can stay running in the system tray when the window is closed (background mode is not available on macOS).

Honest caveats:
- This feature is **Experimental**, requires a running Slicenv and an internet connection, and has a **30 MB** model limit. The shared server has daily limits and can be paused.
- Models and answers pass through the Slicenv relay server: it forwards them and does not store them, but the operator could technically see them. If that does not suit you, you can run your own Cloudflare Worker from the `relay/` folder.
- Slicenv is an independent, free, open-source project — not affiliated with Anthropic, Bambu Lab, or OrcaSlicer. It works with OrcaSlicer and Bambu Studio underneath (Linux x86_64, Windows 10/11 x64, and experimental unsigned macOS builds).

Repo: https://github.com/arximus88/slicenv
Website: https://slicenv.borys.app
Privacy policy: https://slicenv.borys.app/privacy

Happy to answer questions about the workflow, the permission model, or the release.

---

## 2. r/3Dprinting

> **Before posting:** check live sidebar rules at `https://www.reddit.com/r/3Dprinting/about/rules/` (self-promotion cooldown, karma requirement, and whether a photo of a real physical print is required alongside the screen recording).

### Title
`From Claude 3D Builds straight to your print plate — Slicenv 0.2.0 (free, open-source)`

### Body

From Claude 3D Builds straight to your print plate.

If you've tried Claude 3D Builds (Anthropic's beta for paid Pro, Max, and Ultra plans), you know how the loop goes: Claude builds a 3D model in chat, then you download the 3MF and open it in your slicer yourself — again after every tweak.

In **Slicenv 0.2.0** (a free, open-source desktop app that works with your installed OrcaSlicer or Bambu Studio engine), I added **support for Claude 3D Builds (Experimental)** so the chat can prepare the plate directly:

- Claude sends the model to Slicenv, puts the parts on plates, sets the numeric print settings you ask for, slices with your engine, and looks at the render and individual layers to report time, filament, and warnings.
- Ask for a change to one part ("make the lid 2 mm thicker and replace only it") and only that part is replaced — the rest of your plate layout and settings stay as they are.
- **Only you print.** Edits from the chat are off until you allow them, and Claude has no printer commands, no file paths, and no access to custom G-code. You review the sliced plate in Slicenv and start the print yourself.

*(Attach the live recording of 3D Builds → Slicenv → tweak → replace part, plus a photo of a real printed part.)*

**How to connect (no account needed):** turn on the connection in Slicenv (**Claude and other AI** → **Claude 3D Builds**), add `https://mcp.slicenv.borys.app/mcp` as a custom connector in Claude (or install the plugin), enter the code from Slicenv, and confirm access in the app. On Linux and Windows, Slicenv can keep running in the system tray with the window closed (not available on macOS).

**Caveats:** this is an **Experimental** feature with a **30 MB** model limit, and the shared server has daily limits and can be paused. Models pass through the Slicenv server — it does not store them, though the operator could technically see them. If you'd rather not use the shared server, you can run your own Cloudflare Worker from the `relay/` folder.

Slicenv is an independent open-source project, not affiliated with Anthropic, Bambu Lab, or OrcaSlicer.

- Website: https://slicenv.borys.app
- GitHub: https://github.com/arximus88/slicenv

---

## 3. r/BambuLab

> **Before posting:** check live sidebar rules at `https://www.reddit.com/r/BambuLab/about/rules/` (especially self-promotion / free software rules; do not include any donation or paid links).

### Title
`From Claude 3D Builds straight to your print plate — Slicenv 0.2.0 (free open-source app that works with Bambu Studio / OrcaSlicer)`

### Body

From Claude 3D Builds straight to your print plate.

**Slicenv** is a free, open-source desktop app for arranging models, previewing sliced layers, and sending prints, while your installed Bambu Studio or OrcaSlicer does the slicing underneath.

In **0.2.0**, I added **support for Claude 3D Builds (Experimental)** (Anthropic's beta for paid Pro, Max, and Ultra plans):

- Instead of downloading a 3MF from chat and opening it in your slicer every time, Claude puts the parts onto your plates in Slicenv, applies the numeric settings you ask for, slices with your Bambu Studio or OrcaSlicer engine, and checks the render and individual layers.
- When you revise one part, Slicenv replaces only that part — the rest of your layout and settings stay untouched.
- **Only you print.** Editing from the chat is off until you turn it on. Claude has no printer commands, cannot see file paths or printer details, and cannot touch custom G-code. You inspect the sliced plate and send the job yourself over your local network or through Bambu Connect (Windows and macOS). Printing over Bambu Cloud is not possible from Slicenv.

**Setup:** turn on the connection in Slicenv (**Claude and other AI** → **Claude 3D Builds**), add `https://mcp.slicenv.borys.app/mcp` as a custom connector in Claude, enter the code from Slicenv, and confirm in the app. On Linux and Windows, Slicenv can run in the system tray with the window closed (macOS does not support background mode).

**Limits & privacy:** Experimental feature, **30 MB** model limit, shared server has daily limits and can be paused. Models pass through the Slicenv server: it does not store them, but the operator could technically see them (if you prefer, you can run your own Cloudflare Worker from `relay/`).

100% free and open-source. Independent project — not affiliated with Anthropic, Bambu Lab, or OrcaSlicer.

- Website: https://slicenv.borys.app
- GitHub: https://github.com/arximus88/slicenv

---

## 4. r/ClaudeAI

> **Before posting:** check live sidebar rules at `https://www.reddit.com/r/ClaudeAI/about/rules/` and whether the weekly Project Showcase Discussion Hub is pinned.

### Title
`From Claude 3D Builds straight to your print plate — MCP connector in Slicenv 0.2.0 (Experimental)`

### Body

From Claude 3D Builds straight to your print plate.

Claude 3D Builds (Anthropic's beta for paid Pro, Max, and Ultra plans) lets you design 3D models right in a chat, but without a bridge you still download the 3MF and open it in a slicer yourself on every iteration.

In **Slicenv 0.2.0** (a free, open-source desktop app that works with OrcaSlicer and Bambu Studio underneath), I added **support for Claude 3D Builds (Experimental)**:

- **Plate prep from chat:** Claude sends the model to Slicenv, lays parts out across plates, sets the numeric print settings you ask for, slices with your local engine, and looks at the rendered plate and individual layers (`render_layers`) to report print time, filament, and warnings.
- **Replace only what changed:** When you ask Claude to tweak one part, `replace_model` swaps only that part while keeping the rest of the layout and your settings.
- **Strict permission boundary:** Editing from the chat is off until you allow it (**View and slice** vs **View, slice and edit**). Claude has no printer commands, does not see file paths or printer details, and cannot read or change custom G-code. Only you can start a print.

**How to connect (no account needed):**
1. Turn on the connection in Slicenv (**Claude and other AI** → **Claude 3D Builds**).
2. In claude.ai, add `https://mcp.slicenv.borys.app/mcp` as a custom connector (Customize → Connectors → Add custom connector), or install the plugin via Customize → Plugins (in Claude Code: `/plugin install slicenv --marketplace arximus88/slicenv`).
3. Click **Connect** in Claude, click **Get a code** in Slicenv, enter the 5-minute one-time code on `mcp.slicenv.borys.app`, and confirm the matching two-digit number in Slicenv.

On Linux and Windows, Slicenv can stay in the system tray with the window closed (not available on macOS).

**Experimental notes:** 30 MB model limit; the shared server has daily limits and can be paused. Models and answers pass through the Slicenv relay server — it does not store them, though the operator could technically see them. If you'd rather not use the shared server, you can self-host the Cloudflare Worker from `relay/`.

Independent open-source project — works with Claude, not affiliated with Anthropic, Bambu Lab, or OrcaSlicer.

- GitHub: https://github.com/arximus88/slicenv
- Website: https://slicenv.borys.app
- Privacy policy: https://slicenv.borys.app/privacy

---

## 5. X / Threads (6-post thread)

### Post 1/6 (Hook + 8s GIF)
From Claude 3D Builds straight to your print plate.

Claude 3D Builds (Anthropic's beta for Pro, Max, Ultra) designs a 3D model in chat. Without Slicenv, you download the 3MF and open it in a slicer yourself.

With Slicenv 0.2.0 (Experimental), Claude prepares the plate for you — and only you press Print.

### Post 2/6 (In-place replacement)
The real time-saver shows up on the second and third edit.

Ask Claude to tweak one part and Slicenv replaces only that part. The rest of your plate layout and your settings stay put.

### Post 3/6 (Real slicing + layer check)
Slicenv uses your installed OrcaSlicer or Bambu Studio engine underneath.

Claude lays out the parts, sets the numeric settings you ask for, slices the plate, checks the render and individual layers, and leaves the ready slice in your window.

### Post 4/6 (Safety boundary)
Only a human can print.

- Editing from chat is off until you allow it
- Zero printer commands
- No file paths or printer details shared
- No reading or editing custom G-code

You review the preview and start the print yourself.

### Post 5/6 (Setup + caveats)
Setup (no account needed):
1. Turn on the connection in Slicenv
2. Add `https://mcp.slicenv.borys.app/mcp` in Claude
3. Enter the one-time code from Slicenv and confirm

Experimental, 30 MB limit. Models pass through the Slicenv server (not stored, though the operator could technically see them); self-hosting via `relay/` is an option.

### Post 6/6 (Links + independence)
Slicenv 0.2.0 is free and open-source for Linux, Windows, and experimental macOS (background tray mode on Linux & Windows).

Independent project — works with Claude, not affiliated with Anthropic, Bambu Lab, or OrcaSlicer.

https://slicenv.borys.app
https://github.com/arximus88/slicenv

---

## 6. LinkedIn

From Claude 3D Builds straight to your print plate.

Claude 3D Builds (Anthropic's beta for paid Pro, Max, and Ultra plans) lets you create a 3D model from a conversation. Without a direct bridge, every revision still means downloading a 3MF and opening it in your slicer yourself.

In **Slicenv 0.2.0**, I added **support for Claude 3D Builds (Experimental)**:

- Claude sends the model to Slicenv on your computer, arranges parts across plates, sets the numeric print settings you ask for, slices with your installed OrcaSlicer or Bambu Studio engine, and inspects the rendered plate and individual layers.
- When you modify one part, Slicenv replaces only that part — the rest of your layout and settings remain intact.
- **Only a human can print.** Editing from the chat is disabled until you explicitly allow it. Claude has no printer commands, does not see file paths or printer details, and cannot read or modify custom G-code.

Connecting takes no account: turn on the connection in Slicenv (**Claude and other AI** → **Claude 3D Builds**), add `https://mcp.slicenv.borys.app/mcp` as a custom connector in Claude, enter the one-time code from Slicenv, and confirm access in the app. On Linux and Windows, Slicenv can stay running in the system tray when the window is closed (background mode is not available on macOS).

A few transparent caveats: this is an **Experimental** feature with a **30 MB** model limit, and the shared server has daily limits and can be paused. Models pass through the Slicenv server — it forwards them and does not store them, though whoever runs the server could technically see them. If you prefer not to use the shared server, you can run your own Cloudflare Worker from the `relay/` folder.

Slicenv is a free, independent, open-source project — not affiliated with Anthropic, Bambu Lab, or OrcaSlicer.

- Website: https://slicenv.borys.app
- GitHub: https://github.com/arximus88/slicenv
- Privacy policy: https://slicenv.borys.app/privacy
