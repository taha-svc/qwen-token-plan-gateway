// AudioWorklet for the playground's voice tab: the microphone as 40 ms chunks of PCM16 at the
// audio context's sample rate (the gateway resamples it for Token Plan), plus an input level.

const CHUNK_SECONDS = 0.04;

class MicCapture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.frames = Math.round(sampleRate * CHUNK_SECONDS);
    this.reset();
  }

  reset() {
    this.pcm = new Int16Array(this.frames);
    this.filled = 0;
    this.energy = 0;
  }

  process(inputs) {
    const samples = inputs[0]?.[0];
    if (!samples) return true;
    for (const raw of samples) {
      const s = Math.max(-1, Math.min(1, raw));
      this.pcm[this.filled++] = s < 0 ? s * 0x8000 : s * 0x7fff;
      this.energy += s * s;
      if (this.filled === this.frames) {
        const level = Math.sqrt(this.energy / this.frames);
        this.port.postMessage({ pcm: this.pcm.buffer, level }, [this.pcm.buffer]);
        this.reset();
      }
    }
    return true;
  }
}

registerProcessor("mic-capture", MicCapture);
