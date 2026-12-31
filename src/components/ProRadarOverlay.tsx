import { useEffect, useRef } from "react";
import type { OverlayConfig, RadarSnapshot } from "../types/radar";

interface Props {
  snapshot: RadarSnapshot | null;
  config: OverlayConfig;
  showGroundTruth?: boolean;
  transparentHud?: boolean;
  forcePreview?: boolean;
  editMode?: boolean;
  size?: number;
}

/**
 * Crisp flat iRacing 2025/2026 Native UI top-down racecar silhouette.
 * Zero heavy neon blur; thin dark outer keyline keeps cars razor-sharp over both bright sky & dark asphalt.
 */
function drawIRacingCar(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  w: number,
  h: number,
  fill: string,
  border: string,
  isEgo: boolean,
  dashed = false,
  headingRad = 0,
) {
  ctx.save();
  ctx.translate(cx, cy);
  if (headingRad !== 0) {
    ctx.rotate(headingRad);
  }

  const hw = w * 0.5;
  const hh = h * 0.5;

  if (dashed) {
    ctx.setLineDash([3, 3]);
  }

  // Clean chamfered motorsport silhouette (sharp iRacing HUD visual language)
  ctx.beginPath();
  ctx.moveTo(-hw * 0.62, -hh);
  ctx.lineTo(hw * 0.62, -hh);
  ctx.quadraticCurveTo(hw, -hh * 0.90, hw, -hh * 0.58);
  ctx.lineTo(hw, hh * 0.72);
  ctx.quadraticCurveTo(hw, hh, hw * 0.70, hh);
  ctx.lineTo(-hw * 0.70, hh);
  ctx.quadraticCurveTo(-hw, hh, -hw, hh * 0.72);
  ctx.lineTo(-hw, -hh * 0.58);
  ctx.quadraticCurveTo(-hw, -hh * 0.90, -hw * 0.62, -hh);
  ctx.closePath();

  // Subtle dark outer keyline for contrast on transparent sky/track backgrounds
  if (!dashed) {
    ctx.strokeStyle = "rgba(0, 0, 0, 0.78)";
    ctx.lineWidth = 3.2;
    ctx.stroke();
  }

  ctx.fillStyle = fill;
  ctx.fill();

  ctx.strokeStyle = border;
  ctx.lineWidth = isEgo ? 1.4 : 1.3;
  ctx.stroke();
  ctx.setLineDash([]);

  if (!dashed) {
    // Minimal dark windshield / canopy cut
    ctx.fillStyle = "rgba(9, 13, 22, 0.72)";
    ctx.beginPath();
    ctx.roundRect(-hw * 0.54, -hh * 0.28, hw * 1.08, hh * 0.58, 2);
    ctx.fill();

    // Subtle nose direction indicator bar
    ctx.fillStyle = isEgo ? "#38bdf8" : "#fef08a";
    ctx.fillRect(-hw * 0.48, -hh * 0.94, hw * 0.96, 2.0);
  }

  ctx.restore();
}

/**
 * Sharp flat iRacing-style flank proximity warning arc (no heavy bloom).
 */
function drawFlankAlertBar(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  radius: number,
  side: "left" | "right",
  severity: number,
  isOverlap: boolean,
) {
  if (severity <= 0.02) return;
  ctx.save();
  const span = (isOverlap ? 36 : 24) * (Math.PI / 180);
  const centerAngle = side === "left" ? Math.PI : 0;
  const a0 = centerAngle - span;
  const a1 = centerAngle + span;

  // Dark backing stroke for crisp legibility over bright sky/track
  ctx.strokeStyle = `rgba(0, 0, 0, ${0.45 * severity})`;
  ctx.lineWidth = isOverlap ? 7.5 : 5.5;
  ctx.lineCap = "butt";
  ctx.beginPath();
  ctx.arc(cx, cy, radius, a0, a1);
  ctx.stroke();

  // Sharp flat iRacing crimson / amber LED bar
  ctx.strokeStyle = isOverlap
    ? `rgba(239, 68, 68, ${0.72 + 0.28 * severity})`
    : `rgba(245, 158, 11, ${0.60 + 0.35 * severity})`;
  ctx.lineWidth = isOverlap ? 4.5 : 3.2;
  ctx.beginPath();
  ctx.arc(cx, cy, radius, a0, a1);
  ctx.stroke();

  ctx.restore();
}

export function ProRadarOverlay({
  snapshot,
  config,
  showGroundTruth = false,
  transparentHud = true,
  forcePreview = false,
  editMode = false,
  size = 320,
}: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const fadeRef = useRef<number>(0.0);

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

    const rangeM = config.range_m; // 10, 14, or 20m
    const liveCars = snapshot?.cars ?? [];
    const hasNearbyCar =
      liveCars.some((c) => Math.hypot(c.dx, c.dy) < rangeM + 1.5) ||
      (snapshot?.car_left_right ?? 1) >= 2;

    // Silent Standby: stay 100% invisible when not driving unless in Edit Mode or forcePreview
    if (transparentHud && !editMode && !forcePreview && (!snapshot || !snapshot.radar_active)) {
      fadeRef.current = 0.0;
      ctx.save();
      ctx.scale(dpr, dpr);
      ctx.clearRect(0, 0, size, size);
      ctx.restore();
      return;
    }

    // Auto-Hide When Clear (default true): 100% hidden (0.0) when track is clear,
    // smoothly expands in at configured opacity (default 50%) when a car enters range!
    const targetAlpha = editMode
      ? config.opacity
      : transparentHud && config.auto_fade && !hasNearbyCar
        ? 0.0
        : config.opacity;
    const fadeSpeed = targetAlpha > fadeRef.current ? 0.24 : 0.10;
    fadeRef.current += (targetAlpha - fadeRef.current) * fadeSpeed;
    if (Math.abs(fadeRef.current - targetAlpha) < 0.008) {
      fadeRef.current = targetAlpha;
    }

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, size, size);

    if (transparentHud && fadeRef.current <= 0.01 && !editMode) {
      ctx.restore();
      return;
    }

    ctx.globalAlpha = transparentHud ? Math.max(0.0, fadeRef.current) : 1.0;

    const cx = size / 2;
    const cy = size / 2;
    const outerR = size * 0.445;
    const pxPerM = outerR / rangeM;
    const curbActive = (snapshot?.curb_artifact_score ?? 0) > 0.25;

    // 1. Background:
    //    - Transparent HUD: 100% CLEAR / NO BACKGROUND FILL (never blocks track view!)
    //    - Debug Studio Preview: clean dark motorsport canvas
    if (!transparentHud) {
      ctx.fillStyle = "#0b0f17";
      ctx.fillRect(0, 0, size, size);
    }

    // 2. Ultra-clean iRacing Native Tactical Guides (thin crisp white/dark-keylined hairlines)
    const ringSteps = rangeM <= 10 ? [5] : rangeM <= 14 ? [5, 10] : [6, 12];
    for (const rM of ringSteps) {
      const rPx = rM * pxPerM;
      ctx.strokeStyle = "rgba(0, 0, 0, 0.35)";
      ctx.lineWidth = 2.0;
      ctx.beginPath();
      ctx.arc(cx, cy, rPx, 0, Math.PI * 2);
      ctx.stroke();

      ctx.strokeStyle = "rgba(255, 255, 255, 0.30)";
      ctx.lineWidth = 1.0;
      ctx.beginPath();
      ctx.arc(cx, cy, rPx, 0, Math.PI * 2);
      ctx.stroke();

      ctx.fillStyle = "rgba(255, 255, 255, 0.68)";
      ctx.font = "700 8.5px ui-monospace, SFMono-Regular, monospace";
      ctx.textAlign = "center";
      ctx.fillText(`${rM}m`, cx, cy - rPx + 9.5);
    }

    // Subtle horizontal lateral axis + front/rear bumper reference ticks (instant overlap read!)
    const gapR = 2.4 * pxPerM;
    const bumperY = 2.3 * pxPerM;
    const tickX0 = 1.5 * pxPerM;
    const tickX1 = 3.1 * pxPerM;

    const drawGuides = (color: string, width: number) => {
      ctx.strokeStyle = color;
      ctx.lineWidth = width;
      ctx.beginPath();
      // Lateral center axis
      ctx.moveTo(cx - outerR * 0.86, cy);
      ctx.lineTo(cx - gapR, cy);
      ctx.moveTo(cx + gapR, cy);
      ctx.lineTo(cx + outerR * 0.86, cy);
      // Front & rear bumper alignment ticks
      ctx.moveTo(cx - tickX1, cy - bumperY);
      ctx.lineTo(cx - tickX0, cy - bumperY);
      ctx.moveTo(cx + tickX0, cy - bumperY);
      ctx.lineTo(cx + tickX1, cy - bumperY);
      ctx.moveTo(cx - tickX1, cy + bumperY);
      ctx.lineTo(cx - tickX0, cy + bumperY);
      ctx.moveTo(cx + tickX0, cy + bumperY);
      ctx.lineTo(cx + tickX1, cy + bumperY);
      ctx.stroke();
    };
    drawGuides("rgba(0, 0, 0, 0.35)", 2.0);
    drawGuides("rgba(255, 255, 255, 0.34)", 1.0);

    // 3. Optional subtle 360° Sonic Ring (off by default in production; toggleable in debug)
    if (config.show_sonic_ring && snapshot && snapshot.azimuth_spectrum_72.length === 72) {
      ctx.save();
      const sonicR = outerR - 2;
      for (let i = 0; i < 72; i++) {
        const v = snapshot.azimuth_spectrum_72[i];
        if (v < 0.75) continue;
        const mag = Math.min(1, Math.log1p(v) / Math.log1p(14));
        const deg0 = -180 + i * 5 - 2.6;
        const a0 = ((deg0 - 90) * Math.PI) / 180;
        const a1 = ((deg0 + 5.2 - 90) * Math.PI) / 180;
        ctx.strokeStyle = curbActive
          ? `rgba(245, 158, 11, ${0.22 + 0.5 * mag})`
          : `rgba(56, 189, 248, ${0.20 + 0.6 * mag})`;
        ctx.lineWidth = 2.0 + 3.0 * mag;
        ctx.beginPath();
        ctx.arc(cx, cy, sonicR, a0, a1);
        ctx.stroke();
      }
      ctx.restore();
    }

    // 4. Preview cars when Edit Mode is active with no live traffic (so user can judge 50% opacity & size!)
    const displayCars =
      editMode && liveCars.length === 0
        ? [
            {
              car_idx: 91,
              dx: -2.55,
              dy: -0.5,
              vx: 0,
              vy: 1.8,
              sigma_x: 0.3,
              confidence: 0.95,
              matched_peak_deg: -100,
            },
            {
              car_idx: 92,
              dx: 2.75,
              dy: -6.8,
              vx: 0,
              vy: 3.1,
              sigma_x: 0.5,
              confidence: 0.9,
              matched_peak_deg: 158,
            },
          ]
        : liveCars;

    const clr = editMode && liveCars.length === 0 ? 2 : (snapshot?.car_left_right ?? 1);
    let leftSev = clr === 2 || clr === 4 || clr === 5 ? 1.0 : 0.0;
    let rightSev = clr === 3 || clr === 4 || clr === 6 ? 1.0 : 0.0;
    let leftOverlap = leftSev >= 1.0;
    let rightOverlap = rightSev >= 1.0;

    for (const c of displayCars) {
      const dist = Math.hypot(c.dx, c.dy);
      if (dist > 11.0) continue;
      const isOv = Math.abs(c.dy) <= 4.8 && Math.abs(c.dx) <= 4.6;
      const sev = isOv ? 1.0 : Math.max(0, 1.0 - (dist - 4.5) / 6.5) * 0.78;
      if (c.dx < -0.5) {
        leftSev = Math.max(leftSev, sev);
        if (isOv) leftOverlap = true;
      } else if (c.dx > 0.5) {
        rightSev = Math.max(rightSev, sev);
        if (isOv) rightOverlap = true;
      }
    }

    drawFlankAlertBar(ctx, cx, cy, outerR + 1, "left", leftSev, leftOverlap);
    drawFlankAlertBar(ctx, cx, cy, outerR + 1, "right", rightSev, rightOverlap);

    // 5. Clip cars cleanly inside circular radar scope
    const egoSpeedMps = Math.max((snapshot?.ego_speed_kph ?? 0) / 3.6, 12.0);
    ctx.save();
    ctx.beginPath();
    ctx.arc(cx, cy, outerR - 1, 0, Math.PI * 2);
    ctx.clip();

    const carW = 2.0 * pxPerM;
    const carH = 4.6 * pxPerM;

    // Optional Mock Ground Truth (Debug Studio only)
    if (showGroundTruth && snapshot) {
      for (const gt of snapshot.ground_truth) {
        if (!gt.active || Math.hypot(gt.dx, gt.dy) > rangeM + 2.5) continue;
        drawIRacingCar(
          ctx,
          cx + gt.dx * pxPerM,
          cy - gt.dy * pxPerM,
          carW,
          carH,
          "rgba(63, 185, 80, 0.16)",
          "#3fb950",
          false,
          true,
        );
      }
    }

    // Opponent silhouettes
    for (const car of displayCars) {
      const dist = Math.hypot(car.dx, car.dy);
      if (dist > rangeM + 2.5) continue;

      const px = cx + car.dx * pxPerM;
      const py = cy - car.dy * pxPerM;
      const isOverlap = Math.abs(car.dy) <= 4.75 && Math.abs(car.dx) <= 4.5;
      const isClosing = dist < 8.5;
      const carHeading = Math.max(-0.14, Math.min(0.14, car.vx / Math.max(egoSpeedMps, 12.0)));

      const fill = isOverlap ? "#e11d48" : isClosing ? "#f59e0b" : "#94a3b8";
      const border = isOverlap ? "#fecdd3" : isClosing ? "#fef3c7" : "#e2e8f0";

      // Clean flat door-to-door overlap zone indicator
      if (isOverlap) {
        const egoEdgeX = car.dx < 0 ? cx - carW * 0.52 : cx + carW * 0.52;
        const oppEdgeX = car.dx < 0 ? px + carW * 0.52 : px - carW * 0.52;
        const overlapTop = Math.max(cy - carH * 0.5, py - carH * 0.5);
        const overlapBot = Math.min(cy + carH * 0.5, py + carH * 0.5);
        if (overlapBot > overlapTop && Math.abs(oppEdgeX - egoEdgeX) > 2) {
          ctx.fillStyle = "rgba(225, 29, 72, 0.28)";
          ctx.fillRect(
            Math.min(egoEdgeX, oppEdgeX),
            overlapTop,
            Math.abs(oppEdgeX - egoEdgeX),
            overlapBot - overlapTop,
          );
        }
      }

      // Fast-closing vector line
      const closingMps = car.dy < 0 ? car.vy : -car.vy;
      if (closingMps > 2.2) {
        ctx.save();
        const vecLen = Math.min(22, closingMps * 2.6);
        const dirY = car.dy < 0 ? -1 : 1;
        ctx.strokeStyle = isOverlap ? "rgba(248, 113, 113, 0.8)" : "rgba(251, 191, 36, 0.75)";
        ctx.lineWidth = 1.6;
        ctx.beginPath();
        ctx.moveTo(px, py + dirY * (carH * 0.52));
        ctx.lineTo(px, py + dirY * (carH * 0.52 + vecLen));
        ctx.stroke();
        ctx.restore();
      }

      // Honest visual confidence: unconfirmed lateral estimates (distant telemetry-only cars
      // OR close cars whose side was only guessed without CarLeftRight/audio lock) render
      // translucent & dashed so the driver never mistakes an estimate for a confirmed lane.
      const isDistantTelemetryOnly = car.sigma_x > 1.25 && Math.abs(car.dy) > 5.5;
      const isUnconfirmedClose = car.sigma_x >= 1.20 && !isDistantTelemetryOnly;
      const isDashed = isDistantTelemetryOnly || isUnconfirmedClose;
      ctx.save();
      if (isDistantTelemetryOnly) {
        ctx.globalAlpha = 0.42;
      } else if (isUnconfirmedClose) {
        ctx.globalAlpha = 0.62;
      }
      drawIRacingCar(ctx, px, py, carW, carH, fill, border, false, isDashed, carHeading);
      ctx.restore();

      // Only display lateral door-gap meters when truly close & acoustically/telemetry locked!
      if (config.show_clearance && Math.abs(car.dy) <= 5.2 && car.sigma_x <= 0.85) {
        const doorGap = Math.max(0, Math.abs(car.dx) - 2.0);
        ctx.font = "700 9.5px ui-monospace, SFMono-Regular, monospace";
        ctx.textAlign = "center";
        ctx.strokeStyle = "rgba(0, 0, 0, 0.82)";
        ctx.lineWidth = 2.5;
        ctx.strokeText(`${doorGap.toFixed(1)}m`, px, py + carH * 0.5 + 11);
        ctx.fillStyle = isOverlap ? "#fecdd3" : "#f8fafc";
        ctx.fillText(`${doorGap.toFixed(1)}m`, px, py + carH * 0.5 + 11);
      }
    }

    // 6. Ego Car (crisp pure-white iRacing center silhouette)
    drawIRacingCar(ctx, cx, cy, carW, carH, "#f8fafc", "#ffffff", true, false, 0);

    ctx.restore(); // end circular clip

    // 7. Authentic iRacing Black-Box Style Spotter Banner (sharp 2px corners, strictly native CarLeftRight)
    const ss = snapshot?.session_state ?? 4;
    const isFormationHud = (ss === 2 || ss === 3) && (snapshot?.radar_active ?? false);
    if (transparentHud && !editMode && (clr >= 2 || curbActive || isFormationHud)) {
      const text =
        clr === 4
          ? "◀ 3-WIDE ▶"
          : clr === 2 || clr === 5
            ? "◀ CAR LEFT"
            : clr === 3 || clr === 6
              ? "CAR RIGHT ▶"
              : curbActive
                ? "CURB"
                : ss === 2
                  ? "GRID 2×2"
                  : "PACE LAP";
      const bg =
        clr >= 2
          ? "rgba(185, 28, 28, 0.92)"
          : curbActive
            ? "rgba(180, 83, 9, 0.88)"
            : "rgba(15, 23, 42, 0.82)";
      const stroke =
        clr >= 2
          ? "rgba(254, 202, 202, 0.65)"
          : curbActive
            ? "rgba(253, 230, 138, 0.55)"
            : "rgba(148, 163, 184, 0.45)";
      const badgeW = 106;

      ctx.fillStyle = bg;
      ctx.beginPath();
      ctx.roundRect(cx - badgeW / 2, size - 24, badgeW, 19, 2);
      ctx.fill();
      ctx.strokeStyle = stroke;
      ctx.lineWidth = 1;
      ctx.stroke();

      ctx.fillStyle = "#ffffff";
      ctx.font = "800 10px ui-monospace, SFMono-Regular, monospace";
      ctx.textAlign = "center";
      ctx.fillText(text, cx, size - 11);
    }

    ctx.restore();
  }, [snapshot, config, showGroundTruth, transparentHud, forcePreview, editMode, size]);

  return (
    <canvas
      ref={canvasRef}
      style={{
        width: size,
        height: size,
        display: "block",
      }}
    />
  );
}
