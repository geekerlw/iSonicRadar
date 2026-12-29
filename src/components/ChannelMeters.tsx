import { useEffect, useRef } from "react";
import type { RadarSnapshot } from "../types/radar";

interface Props {
  snapshot: RadarSnapshot | null;
  width?: number;
  height?: number;
}

const DIR_LABELS = ["FL", "FR", "FC", "BL", "BR", "SL", "SR"];
const DIR_RAW_IDX = [0, 1, 2, 4, 5, 6, 7];

export function ChannelMeters({ snapshot, width = 440, height = 185 }: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const cv = canvasRef.current;
    if (!cv) return;
    const dpr = window.devicePixelRatio || 1;
    if (cv.width !== width * dpr || cv.height !== height * dpr) {
      cv.width = width * dpr;
      cv.height = height * dpr;
    }
    const ctx = cv.getContext("2d");
    if (!ctx) return;

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.fillStyle = "#080c12";
    ctx.fillRect(0, 0, width, height);

    const baseY = height - 28;
    const maxH = height - 56;

    ctx.fillStyle = "#8b949e";
    ctx.font = "10px -apple-system, sans-serif";
    ctx.fillText("Gray: Raw 7.1  |  Cyan: Ego-Cancelled Residual  |  Green: Bridged 2.0 Out", 12, 16);

    const colW = 36;
    const startX = 16;
    const curb = (snapshot?.curb_artifact_score ?? 0) > 0.25;

    for (let i = 0; i < DIR_LABELS.length; i++) {
      const x = startX + i * colW;
      const rawV = snapshot ? Math.min(1, (snapshot.channel_rms_raw[DIR_RAW_IDX[i]] ?? 0) / 0.25) : 0;
      const resV = snapshot ? Math.min(1, (snapshot.channel_rms_res[i] ?? 0) / 0.055) : 0;

      ctx.fillStyle = "rgba(139, 148, 158, 0.42)";
      ctx.fillRect(x, baseY - rawV * maxH, 12, rawV * maxH);

      ctx.fillStyle = curb ? "#f85149" : "#39d0d8";
      ctx.fillRect(x + 14, baseY - resV * maxH, 12, resV * maxH);

      ctx.fillStyle = "#c9d1d9";
      ctx.font = "600 10px ui-monospace, SFMono-Regular, monospace";
      ctx.textAlign = "center";
      ctx.fillText(DIR_LABELS[i], x + 13, baseY + 14);
    }

    // Divider before 2.0 Bridged Stereo Out
    const sepX = startX + DIR_LABELS.length * colW + 10;
    ctx.strokeStyle = "rgba(148, 163, 184, 0.22)";
    ctx.beginPath();
    ctx.moveTo(sepX, 26);
    ctx.lineTo(sepX, baseY + 14);
    ctx.stroke();

    const outL = snapshot ? Math.min(1, snapshot.bridge_stereo_rms[0] / 0.25) : 0;
    const outR = snapshot ? Math.min(1, snapshot.bridge_stereo_rms[1] / 0.25) : 0;
    const bx = sepX + 18;

    ctx.fillStyle = "#3fb950";
    ctx.fillRect(bx, baseY - outL * maxH, 24, outL * maxH);
    ctx.fillRect(bx + 34, baseY - outR * maxH, 24, outR * maxH);

    ctx.fillStyle = "#3fb950";
    ctx.textAlign = "center";
    ctx.fillText("OUT L", bx + 12, baseY + 14);
    ctx.fillText("OUT R", bx + 46, baseY + 14);

    ctx.restore();
  }, [snapshot, width, height]);

  return <canvas ref={canvasRef} style={{ width, height, borderRadius: 10 }} />;
}
