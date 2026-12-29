import { useEffect, useRef } from "react";
import type { OverlayConfig, RadarSnapshot } from "../types/radar";

interface Props {
  snapshot: RadarSnapshot | null;
  config: OverlayConfig;
  showGroundTruth?: boolean;
  transparentHud?: boolean;
  forcePreview?: boolean;
  size?: number;
}

/**
 * Draw a crisp, broadcast-grade top-down GT3 racecar silhouette (inspired by RaceLab / EdgeOverlay / ACC).
 * Centered at (cx, cy), length hPx, width wPx, facing UP (-y).
 */
function drawGT3Car(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  w: number,
  h: number,
  bodyFill: string,
  bodyStroke: string,
  accentColor: string,
  isEgo: boolean,
  dashed = false,
) {
  ctx.save();
  ctx.translate(cx, cy);

  const hw = w * 0.5;
  const hh = h * 0.5;

  // Soft drop glow under active cars
  if (!dashed) {
    ctx.shadowColor = isEgo ? "rgba(255,255,255,0.28)" : accentColor;
    ctx.shadowBlur = isEgo ? 10 : 14;
  } else {
    ctx.setLineDash([3, 3]);
  }

  // Sculpted GT3 chassis silhouette (tapered aero nose, flared front/rear fenders, pinched waist)
  ctx.beginPath();
  ctx.moveTo(-hw * 0.58, -hh); // front splitter left
  ctx.quadraticCurveTo(0, -hh * 1.05, hw * 0.58, -hh); // curved nose
  ctx.quadraticCurveTo(hw * 0.96, -hh * 0.88, hw, -hh * 0.55); // front-right fender
  ctx.lineTo(hw * 0.94, -hh * 0.12); // sidepod waist in
  ctx.lineTo(hw, hh * 0.32); // rear-right haunch
  ctx.quadraticCurveTo(hw * 0.98, hh * 0.92, hw * 0.72, hh); // rear bumper right
  ctx.lineTo(-hw * 0.72, hh); // rear diffuser
  ctx.quadraticCurveTo(-hw * 0.98, hh * 0.92, -hw, hh * 0.32); // rear-left haunch
  ctx.lineTo(-hw * 0.94, -hh * 0.12); // sidepod waist
  ctx.lineTo(-hw, -hh * 0.55); // front-left fender
  ctx.quadraticCurveTo(-hw * 0.96, -hh * 0.88, -hw * 0.58, -hh);
  ctx.closePath();

  // Metallic vertical body gradient
  if (!dashed) {
    const grad = ctx.createLinearGradient(0, -hh, 0, hh);
    grad.addColorStop(0, bodyFill);
    grad.addColorStop(0.55, bodyFill);
    grad.addColorStop(1, "rgba(15, 23, 42, 0.92)");
    ctx.fillStyle = grad;
  } else {
    ctx.fillStyle = bodyFill;
  }
  ctx.fill();

  ctx.shadowBlur = 0;
  ctx.strokeStyle = bodyStroke;
  ctx.lineWidth = isEgo ? 1.5 : 1.6;
  ctx.stroke();
  ctx.setLineDash([]);

  if (!dashed) {
    // Teardrop dark greenhouse / cockpit canopy
    ctx.beginPath();
    ctx.moveTo(-hw * 0.52, -hh * 0.24);
    ctx.quadraticCurveTo(0, -hh * 0.42, hw * 0.52, -hh * 0.24);
    ctx.lineTo(hw * 0.42, hh * 0.34);
    ctx.quadraticCurveTo(0, hh * 0.46, -hw * 0.42, hh * 0.34);
    ctx.closePath();
    ctx.fillStyle = "rgba(8, 12, 20, 0.88)";
    ctx.fill();

    // Windshield specular glint
    ctx.beginPath();
    ctx.moveTo(-hw * 0.44, -hh * 0.2);
    ctx.quadraticCurveTo(0, -hh * 0.34, hw * 0.44, -hh * 0.2);
    ctx.lineTo(hw * 0.36, -hh * 0.04);
    ctx.quadraticCurveTo(0, -hh * 0.14, -hw * 0.36, -hh * 0.04);
    ctx.closePath();
    ctx.fillStyle = isEgo ? "rgba(255, 255, 255, 0.26)" : "rgba(255, 255, 255, 0.18)";
    ctx.fill();

    // Rear GT wing bar
    ctx.fillStyle = "rgba(15, 23, 42, 0.95)";
    ctx.strokeStyle = bodyStroke;
    ctx.lineWidth = 0.9;
    ctx.beginPath();
    ctx.roundRect(-hw * 0.86, hh * 0.78, hw * 1.72, hh * 0.15, 1.5);
    ctx.fill();
    ctx.stroke();

    // Crisp LED Headlights
    ctx.fillStyle = isEgo ? "#ffffff" : "#fef08a";
    ctx.fillRect(-hw * 0.68, -hh * 0.96, hw * 0.32, 2.2);
    ctx.fillRect(hw * 0.36, -hh * 0.96, hw * 0.32, 2.2);

    // Subtle red tail-light strip
    ctx.fillStyle = "rgba(239, 68, 68, 0.9)";
    ctx.fillRect(-hw * 0.62, hh * 0.95, hw * 0.38, 1.8);
    ctx.fillRect(hw * 0.24, hh * 0.95, hw * 0.38, 1.8);
  }

  ctx.restore();
}

/**
 * Draw a smooth curved blind-spot / proximity arc on the left or right flank of the circular radar.
 */
function drawProximityArc(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  radius: number,
  side: "left" | "right",
  severity: number, // 0..1 (0 = none, 0.45 = amber closing, 1.0 = red overlap)
  isOverlap: boolean,
) {
  if (severity <= 0.02) return;
  ctx.save();
  // Left arc spans roughly 142°..218° in standard canvas angles (0=right, PI=left)
  // Right arc spans roughly -38°..+38°
  const span = (isOverlap ? 42 : 30) * (Math.PI / 180);
  const centerAngle = side === "left" ? Math.PI : 0;
  const a0 = centerAngle - span;
  const a1 = centerAngle + span;

  const color = isOverlap
    ? `rgba(239, 68, 68, ${0.45 + 0.5 * severity})`
    : `rgba(245, 158, 11, ${0.35 + 0.48 * severity})`;

  // Soft outer bloom
  ctx.strokeStyle = isOverlap
    ? `rgba(239, 68, 68, ${0.24 * severity})`
    : `rgba(245, 158, 11, ${0.18 * severity})`;
  ctx.lineWidth = isOverlap ? 13 : 9;
  ctx.lineCap = "round";
  ctx.beginPath();
  ctx.arc(cx, cy, radius, a0, a1);
  ctx.stroke();

  // Sharp core LED arc
  ctx.strokeStyle = color;
  ctx.lineWidth = isOverlap ? 4.2 : 3.0;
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
  size = 324,
}: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const fadeRef = useRef<number>(1.0);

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
    const hasNearbyCar =
      (snapshot?.cars.some((c) => Math.hypot(c.dx, c.dy) < rangeM + 2.5) ?? false) ||
      (snapshot?.car_left_right ?? 1) >= 2;

    // Smooth auto-fade when clear (RaceLab / EdgeOverlay signature UX!)
    const targetAlpha =
      transparentHud && config.auto_fade && !hasNearbyCar ? 0.16 : config.opacity;
    fadeRef.current += (targetAlpha - fadeRef.current) * 0.14;

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, size, size);

    // Silent Standby: stay 100% invisible on transparent HUD / OBS when iRacing is not actively driving
    // (unless user temporarily disabled "仅驾驶时展示" to drag & position the HUD layout!)
    if (transparentHud && !forcePreview && (!snapshot || !snapshot.radar_active)) {
      fadeRef.current = 0.0;
      ctx.restore();
      return;
    }

    ctx.globalAlpha = transparentHud ? fadeRef.current : 1.0;

    const cx = size / 2;
    const cy = size / 2;
    const outerR = size * 0.455;
    // TRUE 1:1 circular metric scale (zero distortion!)
    const pxPerM = outerR / rangeM;

    const isMinimal = config.style === "edge_minimal";
    const isSonic = config.style === "sonic_telemetry";
    const curbActive = (snapshot?.curb_artifact_score ?? 0) > 0.25;

    // 1. Feathered circular dark backdrop (NO harsh box border!)
    if (transparentHud) {
      const bgGrad = ctx.createRadialGradient(cx, cy, outerR * 0.12, cx, cy, outerR * 1.04);
      if (isMinimal) {
        bgGrad.addColorStop(0, "rgba(8, 12, 20, 0.62)");
        bgGrad.addColorStop(0.72, "rgba(8, 12, 20, 0.36)");
        bgGrad.addColorStop(1, "rgba(8, 12, 20, 0.0)");
      } else {
        bgGrad.addColorStop(0, "rgba(10, 15, 24, 0.80)");
        bgGrad.addColorStop(0.78, "rgba(10, 15, 24, 0.62)");
        bgGrad.addColorStop(0.95, "rgba(10, 15, 24, 0.26)");
        bgGrad.addColorStop(1, "rgba(10, 15, 24, 0.0)");
      }
      ctx.fillStyle = bgGrad;
      ctx.beginPath();
      ctx.arc(cx, cy, outerR * 1.04, 0, Math.PI * 2);
      ctx.fill();
    } else {
      ctx.fillStyle = "#080c12";
      ctx.fillRect(0, 0, size, size);
      const bgGrad = ctx.createRadialGradient(cx, cy, 10, cx, cy, outerR * 1.02);
      bgGrad.addColorStop(0, "rgba(18, 28, 44, 0.72)");
      bgGrad.addColorStop(1, "rgba(8, 12, 18, 0.95)");
      ctx.fillStyle = bgGrad;
      ctx.beginPath();
      ctx.arc(cx, cy, outerR * 1.02, 0, Math.PI * 2);
      ctx.fill();
    }

    // 2. Concentric circular range rings & subtle crosshairs (1:1 true circles!)
    const ringSteps = rangeM <= 10 ? [4, 8] : rangeM <= 14 ? [5, 10] : [6, 12, 18];
    ctx.strokeStyle = isMinimal ? "rgba(255, 255, 255, 0.08)" : "rgba(226, 232, 240, 0.11)";
    ctx.lineWidth = 1;
    for (const rM of ringSteps) {
      const rPx = rM * pxPerM;
      ctx.beginPath();
      ctx.arc(cx, cy, rPx, 0, Math.PI * 2);
      ctx.stroke();

      if (!isMinimal) {
        ctx.fillStyle = "rgba(148, 163, 184, 0.44)";
        ctx.font = "600 9px ui-monospace, SFMono-Regular, monospace";
        ctx.textAlign = "center";
        ctx.fillText(`${rM}m`, cx, cy - rPx + 10);
      }
    }

    // Hairline outer bezel circle (subtle, fades cleanly)
    ctx.strokeStyle = isMinimal ? "rgba(255, 255, 255, 0.11)" : "rgba(148, 163, 184, 0.20)";
    ctx.lineWidth = 1.1;
    ctx.beginPath();
    ctx.arc(cx, cy, outerR, 0, Math.PI * 2);
    ctx.stroke();

    // Subtle horizontal & vertical reference crosshairs (with center gap around ego car)
    ctx.strokeStyle = "rgba(255, 255, 255, 0.065)";
    ctx.lineWidth = 1;
    const gapR = 2.8 * pxPerM;
    ctx.beginPath();
    ctx.moveTo(cx - outerR * 0.92, cy);
    ctx.lineTo(cx - gapR, cy);
    ctx.moveTo(cx + gapR, cy);
    ctx.lineTo(cx + outerR * 0.92, cy);
    ctx.moveTo(cx, cy - outerR * 0.92);
    ctx.lineTo(cx, cy - gapR * 1.2);
    ctx.moveTo(cx, cy + gapR * 1.2);
    ctx.lineTo(cx, cy + outerR * 0.92);
    ctx.stroke();

    // 3. Subtle 360° Live Sonic Capon Ring (signature iSonicRadar feature!)
    if ((config.show_sonic_ring || isSonic) && snapshot && snapshot.azimuth_spectrum_72.length === 72) {
      ctx.save();
      const sonicR = outerR - 3;
      for (let i = 0; i < 72; i++) {
        const v = snapshot.azimuth_spectrum_72[i];
        if (v < 0.75) continue;
        const mag = Math.min(1, Math.log1p(v) / Math.log1p(14));
        const deg0 = -180 + i * 5 - 2.6;
        const a0 = ((deg0 - 90) * Math.PI) / 180;
        const a1 = ((deg0 + 5.2 - 90) * Math.PI) / 180;

        ctx.strokeStyle = curbActive
          ? `rgba(245, 158, 11, ${0.15 + 0.42 * mag})`
          : `rgba(56, 189, 248, ${0.14 + 0.56 * mag})`;
        ctx.lineWidth = isSonic ? 2.5 + 5.5 * mag : 2 + 3.2 * mag;
        ctx.beginPath();
        ctx.arc(cx, cy, sonicR, a0, a1);
        ctx.stroke();
      }
      ctx.restore();
    }

    // 4. Compute Left & Right Proximity Arc severity (smoothly blending telemetry + CarLeftRight)
    const clr = snapshot?.car_left_right ?? 1;
    let leftSev = clr === 2 || clr === 4 || clr === 5 ? 1.0 : 0.0;
    let rightSev = clr === 3 || clr === 4 || clr === 6 ? 1.0 : 0.0;
    let leftOverlap = leftSev >= 1.0;
    let rightOverlap = rightSev >= 1.0;

    if (snapshot) {
      for (const c of snapshot.cars) {
        const dist = Math.hypot(c.dx, c.dy);
        if (dist > 11.0) continue;
        const isOv = Math.abs(c.dy) <= 4.8 && Math.abs(c.dx) <= 4.6;
        const sev = isOv ? 1.0 : Math.max(0, 1.0 - (dist - 4.5) / 6.5) * 0.75;
        if (c.dx < -0.5) {
          leftSev = Math.max(leftSev, sev);
          if (isOv) leftOverlap = true;
        } else if (c.dx > 0.5) {
          rightSev = Math.max(rightSev, sev);
          if (isOv) rightOverlap = true;
        }
      }
    }

    drawProximityArc(ctx, cx, cy, outerR + 2, "left", leftSev, leftOverlap);
    drawProximityArc(ctx, cx, cy, outerR + 2, "right", rightSev, rightOverlap);

    // 5. Clip cars cleanly inside the circular scope
    ctx.save();
    ctx.beginPath();
    ctx.arc(cx, cy, outerR - 1, 0, Math.PI * 2);
    ctx.clip();

    const carW = 2.0 * pxPerM;
    const carH = 4.6 * pxPerM;

    // Optional Ground Truth silhouettes (when debugging in Studio)
    if (showGroundTruth && snapshot) {
      for (const gt of snapshot.ground_truth) {
        if (!gt.active || Math.hypot(gt.dx, gt.dy) > rangeM + 2.5) continue;
        drawGT3Car(
          ctx,
          cx + gt.dx * pxPerM,
          cy - gt.dy * pxPerM,
          carW,
          carH,
          "rgba(63, 185, 80, 0.14)",
          "#3fb950",
          "#3fb950",
          false,
          true,
        );
      }
    }

    // Tracked Opponents
    if (snapshot) {
      for (const car of snapshot.cars) {
        const dist = Math.hypot(car.dx, car.dy);
        if (dist > rangeM + 2.5) continue;

        const px = cx + car.dx * pxPerM;
        const py = cy - car.dy * pxPerM;
        const isOverlap = Math.abs(car.dy) <= 4.75 && Math.abs(car.dx) <= 4.5;
        const isClosing = dist < 8.5;

        // Threat-graded RaceLab / EdgeOverlay palette
        const bodyFill = isOverlap
          ? "rgba(239, 68, 68, 0.88)"
          : isClosing
            ? "rgba(245, 158, 11, 0.84)"
            : "rgba(56, 189, 248, 0.78)";
        const bodyStroke = isOverlap ? "#fecaca" : isClosing ? "#fde68a" : "#bae6fd";
        const accent = isOverlap ? "#ef4444" : isClosing ? "#f59e0b" : "#38bdf8";

        // Door-to-door horizontal overlap beam (instant visual cue for wheel-to-wheel clearance!)
        if (isOverlap && !isMinimal) {
          const egoEdgeX = car.dx < 0 ? cx - carW * 0.52 : cx + carW * 0.52;
          const oppEdgeX = car.dx < 0 ? px + carW * 0.52 : px - carW * 0.52;
          const overlapTop = Math.max(cy - carH * 0.5, py - carH * 0.5);
          const overlapBot = Math.min(cy + carH * 0.5, py + carH * 0.5);
          if (overlapBot > overlapTop && Math.abs(oppEdgeX - egoEdgeX) > 2) {
            ctx.fillStyle = "rgba(239, 68, 68, 0.18)";
            ctx.fillRect(
              Math.min(egoEdgeX, oppEdgeX),
              overlapTop,
              Math.abs(oppEdgeX - egoEdgeX),
              overlapBot - overlapTop,
            );
          }
        }

        // Subtle lateral uncertainty whisker (only in Sonic Telemetry mode)
        if (isSonic) {
          ctx.strokeStyle = isOverlap ? "rgba(239,68,68,0.48)" : "rgba(56,189,248,0.45)";
          ctx.lineWidth = 3;
          ctx.lineCap = "round";
          ctx.beginPath();
          ctx.moveTo(px - car.sigma_x * pxPerM, py);
          ctx.lineTo(px + car.sigma_x * pxPerM, py);
          ctx.stroke();
        }

        drawGT3Car(ctx, px, py, carW, carH, bodyFill, bodyStroke, accent, false, false);

        // Crisp door clearance badge (e.g. "0.4m")
        if (config.show_clearance && dist < 10.5) {
          const doorGap = Math.max(0, Math.abs(car.dx) - 2.0);
          ctx.fillStyle = isOverlap ? "#fca5a5" : "#e2e8f0";
          ctx.font = "700 9.5px ui-monospace, SFMono-Regular, monospace";
          ctx.textAlign = "center";
          ctx.fillText(`${doorGap.toFixed(1)}m`, px, py + carH * 0.5 + 11);
        }
      }
    }

    // 6. Ego GT3 Car (always crisp pearl-white center focal point)
    drawGT3Car(
      ctx,
      cx,
      cy,
      carW,
      carH,
      "rgba(241, 245, 249, 0.94)",
      "#ffffff",
      "#ffffff",
      true,
      false,
    );

    ctx.restore(); // end circular clip

    // 7. Minimal floating Alert Pill ONLY when active (3-Wide / Car Left / Car Right / Curb)
    if (transparentHud && (clr >= 2 || curbActive || !snapshot?.calibrated)) {
      const text =
        clr === 4
          ? "3-WIDE"
          : clr === 2 || clr === 5
            ? "◀ LEFT"
            : clr === 3 || clr === 6
              ? "RIGHT ▶"
              : curbActive
                ? "CURB GUARD"
                : "CALIBRATING";
      const bg =
        clr >= 2
          ? "rgba(220, 38, 38, 0.90)"
          : curbActive
            ? "rgba(217, 119, 6, 0.86)"
            : "rgba(15, 23, 42, 0.84)";

      ctx.fillStyle = bg;
      ctx.beginPath();
      ctx.roundRect(cx - 46, size - 26, 92, 20, 10);
      ctx.fill();

      ctx.fillStyle = "#ffffff";
      ctx.font = "800 10px ui-monospace, SFMono-Regular, monospace";
      ctx.textAlign = "center";
      ctx.fillText(text, cx, size - 12.5);
    }

    ctx.restore();
  }, [snapshot, config, showGroundTruth, transparentHud, forcePreview, size]);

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
