import { ref, onMounted } from 'vue';
import { command, onEvent, type AudioMetrics, type PlaybackStatus } from '@/platform';
import { useListeners } from '@/shared/lib/listeners';

/**
 * Composable for managing audio status, mute state, audio level, metrics and warning dialogs
 */
export function useAudio() {
  // Real-time audio input volume level (0-100)
  const audioLevel = ref(0);
  
  // Audio mute status
  const isMuted = ref(false);
  
  // Real-time audio performance and network statistics
  const audioMetrics = ref<AudioMetrics | null>(null);
  

  // MicYou BT: whether this PC's sound is being sent to the phone
  const playback = ref<PlaybackStatus>({ enabled: false });

  // MicYou BT: whether the phone uses its headset's microphone; null until the phone says
  const headsetMic = ref<boolean | null>(null);
  
  // Flag showing/hiding the monitoring panel
  const showMonitoringPanel = ref(false);
  
  // Flag indicating if the UDP port fallback warning should be displayed
  const showUdpWarning = ref(false);

  const track = useListeners();

  /**
   * Toggles the mute state of the server-side audio engine
   */
  async function toggleMute() {
    const newVal = !isMuted.value;
    isMuted.value = newVal;
    try {
      await command('set_mute_state', { isMuted: newVal });
    } catch (e) {
      console.error('set_mute_state failed:', e);
      isMuted.value = !newVal;
    }
  }

  /**
   * Toggles the visibility of the monitoring panel
   */
  function toggleMonitoring() {
    showMonitoringPanel.value = !showMonitoringPanel.value;
  }

  onMounted(() => {
    const hideUdpWarning = () => {
      showUdpWarning.value = false;
    };
    void Promise.all([
      track(onEvent('audio-level', (payload) => {
        audioLevel.value = payload;
        if (payload > 0) hideUdpWarning();
      })),
      track(onEvent('audio-metrics', (payload) => {
        audioMetrics.value = payload;
        if (payload.bitrate > 0) hideUdpWarning();
      })),
      // Mute changes made from other surfaces (tray, CLI, phone)
      track(onEvent('mute-state-changed', (payload) => {
        isMuted.value = payload;
      })),
      // The firewall likely blocks the UDP audio port
      track(onEvent('udp_audio_warning', () => {
        if (!isMuted.value) showUdpWarning.value = true;
      })),
      track(onEvent('mic-source-changed', (payload) => {
        headsetMic.value = payload;
      })),
      track(onEvent('playback-changed', (payload) => {
        playback.value = payload;
      })),
      track(onEvent('device-disconnected', () => {
        hideUdpWarning();
        playback.value = { enabled: false };
        headsetMic.value = null;
      })),
      track(onEvent('server-stopped', () => {
        hideUdpWarning();
        playback.value = { enabled: false };
        headsetMic.value = null;
      })),
    ]).catch((e) => console.error('Failed to listen for audio events:', e));
  });

  /** PC sound in the phone's headphones. The phone confirms with `playback-changed`. */
  async function togglePlayback() {
    try {
      await command('set_playback', { enabled: !playback.value.enabled });
    } catch (e) {
      console.error('Failed to switch PC sound:', e);
    }
  }

  /** The phone confirms with `mic-source-changed`, so nothing changes here yet. */
  async function setHeadsetMic(headset: boolean) {
    if (headsetMic.value === headset) return;
    try {
      await command('set_mic_source', { headset });
    } catch (e) {
      console.error('Failed to switch the microphone:', e);
    }
  }

  return {
    headsetMic,
    setHeadsetMic,
    playback,
    togglePlayback,
    audioLevel,
    isMuted,
    audioMetrics,
    showMonitoringPanel,
    showUdpWarning,
    toggleMute,
    toggleMonitoring,
  };
}

