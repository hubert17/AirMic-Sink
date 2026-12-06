import { onBeforeUnmount, onMounted, type Ref } from 'vue';

export function useAudioMeter(
  canvasRef: Ref<HTMLCanvasElement | null>,
  levelRef: Ref<number>,
  accentHex = '#10b981',
) {
  let rafId = 0;
  let peakHold = 0;
  let peakDecayFrames = 0;

  const draw = () => {
    if (!document.hidden) {
      const canvas = canvasRef.value;
      if (canvas) {
        const ctx = canvas.getContext('2d');
        if (ctx) {
          const w = canvas.width;
          const h = canvas.height;
          const level = Math.min(1, Math.max(0, levelRef.value * 2.2));

          if (level >= peakHold) {
            peakHold = level;
            peakDecayFrames = 24;
          } else if (peakDecayFrames > 0) {
            peakDecayFrames -= 1;
          } else {
            peakHold = Math.max(0, peakHold - 0.025);
          }

          ctx.clearRect(0, 0, w, h);
          ctx.fillStyle = '#18181b';
          ctx.fillRect(0, 0, w, h);

          const grad = ctx.createLinearGradient(0, 0, w, 0);
          grad.addColorStop(0, accentHex);
          grad.addColorStop(0.75, '#3b82f6');
          grad.addColorStop(1, '#f43f5e');

          ctx.fillStyle = grad;
          ctx.fillRect(0, 0, w * level, h);

          if (peakHold > 0.02) {
            ctx.fillStyle = '#f4f4f5';
            ctx.fillRect(Math.min(w - 2, w * peakHold), 0, 2, h);
          }
        }
      }
    }
    rafId = requestAnimationFrame(draw);
  };

  onMounted(() => {
    rafId = requestAnimationFrame(draw);
  });

  onBeforeUnmount(() => {
    cancelAnimationFrame(rafId);
  });
}

export function useBufferSparkline(
  canvasRef: Ref<HTMLCanvasElement | null>,
  valueRef: Ref<number>,
  targetRef: Ref<number>,
) {
  const history = new Array<number>(60).fill(0);
  let timer = 0;

  const render = () => {
    if (document.hidden) return;
    history.shift();
    history.push(valueRef.value);

    const canvas = canvasRef.value;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const w = canvas.width;
    const h = canvas.height;
    ctx.clearRect(0, 0, w, h);
    ctx.fillStyle = '#111115';
    ctx.fillRect(0, 0, w, h);

    const maxMs = 150;
    const targetY = h - Math.min(1, targetRef.value / maxMs) * h;
    ctx.strokeStyle = 'rgba(139, 92, 246, 0.45)';
    ctx.setLineDash([3, 3]);
    ctx.beginPath();
    ctx.moveTo(0, targetY);
    ctx.lineTo(w, targetY);
    ctx.stroke();
    ctx.setLineDash([]);

    ctx.strokeStyle = '#38bdf8';
    ctx.lineWidth = 1.6;
    ctx.beginPath();
    for (let i = 0; i < history.length; i++) {
      const x = (i / Math.max(1, history.length - 1)) * w;
      const y = h - Math.min(1, history[i] / maxMs) * h;
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.stroke();
  };

  onMounted(() => {
    timer = window.setInterval(render, 66);
  });

  onBeforeUnmount(() => {
    clearInterval(timer);
  });
}
