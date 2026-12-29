---
full_width: true
toc: false
title: 3D Studio Editor
description: Launch the PlayPilot WebGPU 3D Studio Editor directly in your browser with entity picking, inspector, undo/redo, and blueprint export.
sections:
  - {name: stage, visual: webgpu-embed, mode: editor, label: "PlayPilot 3D Studio Editor -- WebGPU"}
  - capabilities
---
# 3D Studio Editor

Launch **PlayPilot 3D Studio** directly in your browser via `?mode=editor`. The viewport opens with the docked studio panel active, pointer unlocked, debug wireframes enabled, and live frame telemetry streaming from WebGPU.

[Open Fullscreen Editor](../demo/player.html?mode=editor) [Switch to Play Demo](../demo/index.md)

## Editor Stage

Use the docked panel on the right to inspect entities, adjust scene parameters, preview lighting moods, and inspect the render graph in real time.

## Studio Capabilities

| Capability | Description |
| --- | --- |
| 3D Entity Picking | Left-click editable world props in the viewport to select and inspect their bounds and transforms. |
| Undo / Redo History | Use `Ctrl+Z` and `Ctrl+Y` to step backward and forward through scene edits. |
| Blueprint Export | Serialize the editable prop layout as deterministic `SceneBlueprint` JSON. |
| Render Graph Inspector | View pass order, transient resources, and frame timing breakdown directly inside the viewport. |
| Live Hot Reload | Trigger shader and script reload feedback with `F2` while inspecting active diagnostics. |
| Seamless Play Toggle | Press `F1` at any time to hide the Studio panel and jump straight into gameplay. |
