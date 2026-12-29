import { useEffect, useRef } from "react";
import type { RadarSnapshot } from "../types/radar";

interface Props {
  snapshot: RadarSnapshot | null;
  size?: number;
}

export function AzimuthPolar({ snapshot, size = 250 }: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const cv = canvasRef.current;
    if (!cv) return;
    const dpr = window.devicePixelRatio || 1;
    if (cv.width !== size * dpr || cv.height !== size * dpr) {
      cv.width = size * dpr;
      cv.height = size * dpr;
    }
    const ctx = cv.getContext("2d");
    if (!ctx) return;

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.fillStyle = "#080c12";
    ctx.fillRect(0, 0, size, size);

    const cx = size / 2;
    const cy = size / 2;
    const R = size * 0.39;

    ctx.strokeStyle = "rgba(148,163,184,0.18)";
    ctx.lineWidth = 1;
    for (const frac of [0.33, 0.66, 1.0]) {
      ctx.beginPath();
      ctx.arc(cx, cy, R * frac, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.beginPath();
    ctx.moveTo(cx, cy - R);
    ctx.lineTo(cx, cy + R);
    ctx.moveTo(cx - R, cy);
    ctx.lineTo(cx + R, cy);
    ctx.stroke();

    ctx.fillStyle = "#8b949e";
    ctx.font = "600 10px ui-monospace, SFMono-Regular, monospace";
    ctx.textAlign = "center";
    ctx.fillText("F 0°", cx, cy - R - 7);
    ctx.fillText("B 180°", cx, cy + R + 13);
    ctx.fillText("L", cx - R - 11, cy + 4);
    ctx.fillText("R", cx + R + 11, cy + 4);

    if (snapshot && snapshot.azimuth_spectrum_72.length === 72) {
      const curbActive = snapshot.curb_artifact_score > 0.25;
      ctx.beginPath();
      for (let i = 0; i < 72; i++) {
        const deg = -180 + i * 5;
        const rad = (deg * Math.PI) / 180;
        const mag = Math.min(1, Math.log1p(snapshot.azimuth_spectrum_72[i]) / Math.log1p(14));
        const r = 8 + mag * (R - 8);
        const x = cx + r * Math.sin(rad);
        const y = cy - r * Math.cos(rad);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.closePath();
      ctx.fillStyle = curbActive ? "rgba(248,81,73,0.24)" : "rgba(57,208,216,0.32)";
      ctx.strokeStyle = curbActive ? "#f85149" : "#39d0d8";
      ctx.lineWidth = 2;
      ctx.fill();
      ctx.stroke();

      for (const deg of snapshot.peaks_deg) {
        const rad = (deg * Math.PI) / 180;
        ctx.strokeStyle = "#f0883e";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(cx, cy);
        ctx.lineTo(cx + R * Math.sin(rad), cy - R * Math.cos(rad));
        ctx.stroke();
      }
    }

    ctx.restore();
  }, [snapshot, size]);

  return <canvas ref={canvasRef} style={{ width: size, height: size, borderRadius: 10 }} />;
}
