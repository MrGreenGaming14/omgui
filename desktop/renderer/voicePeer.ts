import type {ComposerGlowSettings} from '../shared/preferences';

type Spectrum = {level: number; low: number; mid: number; high: number};
interface TrackSpectrum {
  level(): number;
  sample(): Spectrum;
}
export interface VoiceSignal {
  sample(source: ComposerGlowSettings['source']): Spectrum;
}
const silence: Spectrum = {level: 0, low: 0, mid: 0, high: 0};

/** The analyser taps the call track; no second capture or audio crosses IPC. */
export function createSpectrum(context: AudioContext, stream: MediaStream): TrackSpectrum {
  const analyser = context.createAnalyser();
  analyser.fftSize = 1024;
  analyser.smoothingTimeConstant = 0.45;
  context.createMediaStreamSource(stream).connect(analyser);
  const waves = new Float32Array(analyser.fftSize);
  const bins = new Uint8Array(analyser.frequencyBinCount);
  const bin = (hz: number) => Math.round(hz * analyser.fftSize / context.sampleRate);
  const bass = bin(400), presence = bin(2000), end = Math.min(bin(8000), bins.length);
  const result = {...silence};
  function peak(start: number, stop: number) {
    let max = 0;
    for (let i = start; i < stop; i++) max = Math.max(max, bins[i]);
    return max / 255;
  }
  function level() {
    analyser.getFloatTimeDomainData(waves);
    let power = 0;
    for (let i = 0; i < waves.length; i++) power += waves[i] * waves[i];
    return Math.sqrt(power / waves.length);
  }
  return {level, sample() {
    const rms = level();
    if (rms < 0.002) return silence;
    analyser.getByteFrequencyData(bins);
    result.level = Math.min(1, Math.sqrt((rms - 0.002) * 7));
    result.low = peak(1, bass);
    result.mid = peak(bass, presence);
    result.high = peak(presence, end);
    return result;
  }};
}

/** OMP handles authentication and signaling. The browser is the sole media peer. */
export class VoicePeer implements VoiceSignal {
  private readonly peer = new RTCPeerConnection();
  private readonly transceiver = this.peer.addTransceiver('audio', {direction: 'sendrecv'});
  private readonly context = new AudioContext();
  private input?: TrackSpectrum;
  private output?: TrackSpectrum;
  private readonly speaker = new Audio();
  private microphone?: MediaStreamTrack;
  private closed = false;
  private muted = false;

  constructor(private readonly failed: (problem: string) => void) {
    this.peer.createDataChannel('oai-events');
    this.peer.onconnectionstatechange = () => {
      if (this.peer.connectionState === 'failed') failed('The live audio connection failed.');
    };
    this.peer.ontrack = ({track}) => {
      if (this.closed || track.kind !== 'audio') return;
      const stream = new MediaStream([track]);
      this.output = createSpectrum(this.context, stream);
      this.speaker.srcObject = stream;
      void this.speaker.play().catch(() => { if (!this.closed) failed('Could not play live voice.'); });
    };
  }

  async offer() {
    await this.peer.setLocalDescription();
    return this.peer.localDescription!.sdp;
  }

  async connect(answer: string) {
    await this.peer.setRemoteDescription({type: 'answer', sdp: answer});
    if (this.closed) return;
    const stream = await navigator.mediaDevices.getUserMedia({audio: {echoCancellation: true, noiseSuppression: true}});
    const [track] = stream.getAudioTracks();
    if (this.closed) { track.stop(); return; }
    this.microphone = track;
    track.onended = () => this.failed('The live microphone disconnected.');
    track.enabled = !this.muted;
    this.input = createSpectrum(this.context, stream);
    await this.transceiver.sender.replaceTrack(track);
  }

  setMuted(muted: boolean) {
    this.muted = muted;
    if (this.microphone) this.microphone.enabled = !muted;
  }

  levels() {
    return {input: this.muted ? 0 : this.input?.level() ?? 0, output: this.output?.level() ?? 0};
  }

  sample(source: ComposerGlowSettings['source']) {
    const mic = this.muted || source === 'speech' ? silence : this.input?.sample() ?? silence;
    const speech = source === 'microphone' ? silence : this.output?.sample() ?? silence;
    return mic.level >= speech.level ? mic : speech;
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.microphone?.stop();
    this.speaker.srcObject = null;
    this.peer.close();
    void this.context.close();
  }
}
