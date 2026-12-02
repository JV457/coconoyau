#!/usr/bin/env python3
"""Calcule à l'avance les barres de l'égaliseur du démarrage (15 s, 15 mesures/s, 28 barres).
Usage : python3 niveaux.py musique.mp3   -> affiche le texte base64 à mettre dans ui/index.html (LEVELS)."""
import base64, subprocess, sys
import numpy as np
RATE, FPS, BARS, SECONDS, N = 22050, 15, 28, 15, 2048
raw = subprocess.run(["ffmpeg", "-v", "error", "-i", sys.argv[1], "-t", str(SECONDS + 1), "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"], capture_output=True, check=True).stdout
x = np.concatenate([np.zeros(N // 2), np.frombuffer(raw, np.float32), np.zeros(N)])
edges = np.unique(np.geomspace(4, 750, BARS + 1).astype(int))
while len(edges) < BARS + 1:  # les barres graves ont au moins une case chacune
    edges = np.unique(np.append(edges, next(i for i in range(4, 2000) if i not in edges)))
rows = []
for f in range(FPS * SECONDS):
    spec = np.abs(np.fft.rfft(x[int(f * RATE / FPS):][:N] * np.hanning(N)))
    rows.append([spec[a:b].mean() for a, b in zip(edges[:-1], edges[1:])])
db = 20 * np.log10(np.array(rows) + 1e-6)
top = np.percentile(db, 98, axis=0)
out = np.clip((db - (top - 36)) / 36 * 255, 0, 255).astype(np.uint8)
print(base64.b64encode(out.tobytes()).decode())
