---
full_width: true
toc: false
title: WebGPU Live Demo
description: Play the PlayPilot Ashen Gate vertical slice directly in your browser with hardware WebGPU and WebAssembly SIMD128.
sections:
  - {name: stage, visual: webgpu-embed, mode: demo, label: "PlayPilot Ashen Gate -- WebGPU Demo"}
  - controls
---
# WebGPU Live Demo

Play **Ashen Gate**, the PlayPilot engine integration slice, directly in a WebGPU-capable browser. Everything simulates and renders locally on your GPU via WebAssembly SIMD128 with zero server rendering.

[Open Fullscreen Player](player.html?mode=demo) [Switch to 3D Studio Editor](../editor/index.md)

## Viewport Stage

Click inside the viewport to capture the pointer and explore **The Ashen Reach** (`24.6 km x 24.6 km`, `604 km²`) — a Seoul-scale dark-fantasy open world with 7 regions, 9 Sites of Grace, 10 macro landmarks, a 9-ring camera-snapped Geo-Clipmap, bounded `7x7` cell streaming, and the **Ashen Gate** boss encounter.

## Controls

| Input | Action |
| --- | --- |
| `WASD` / Arrow Keys | Move character |
| Mouse | Orbit viewport (click to lock pointer, `Tab` to release) |
| `Left Click` / `Right Click` | Light attack / Heavy attack |
| `Space` | Dodge roll (on foot) / Ascend (aerial tour) |
| `V` / `Ctrl` | Block (on foot) / Descend (aerial tour) |
| `M` | Toggle **World Atlas** (`604 km²` map & Site of Grace fast-travel) |
| `X` | Cycle traversal mode (`On Foot`, `Spectral Steed`, `Aerial Tour`) |
| `T` | Toggle closed-loop **Auto-Tour** sightseeing cruise across all 7 regions |
| `G` | Warp to next Site of Grace |
| `C` | Parry |
| `Q` / `Middle Click` | Lock on to boss target |
| `1` / `2` / `3` | Switch weapon (Longsword, Greatsword, Twin Daggers) |
| `F` | Weapon skill (consumes FP) |
| `R` | Drink healing flask |
| `E` | Interact (Site of Grace, chest, critical riposte) |
| `F1` | Toggle embedded 3D Studio Editor overlay |
| `F2` | Hot-reload scripts and shaders |
| `F3` | Cycle lighting mood |
| `F5` | Toggle physics and hitbox debug wireframes |
| `F6` / `F9` | Save / Load checkpoint |
| `H` | Toggle controls hint overlay |
