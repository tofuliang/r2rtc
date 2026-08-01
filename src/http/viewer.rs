use bytes::Bytes;
use http_body_util::Full;
use hyper::header::CONTENT_TYPE;
use hyper::{Response, StatusCode};

use super::server::response;

pub(super) fn stream_viewer() -> Response<Full<Bytes>> {
    response(
        StatusCode::OK,
        Some((CONTENT_TYPE, "text/html; charset=utf-8")),
        Bytes::from_static(STREAM_VIEWER_HTML.as_bytes()),
    )
}

const STREAM_VIEWER_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>r2rtc viewer</title>
  <style>
    :root { color-scheme: dark; }

    html,
    body,
    main {
      width: 100%;
      height: 100vh;
      height: 100dvh;
      margin: 0;
      overflow: hidden;
      background: #000;
    }

    body {
      color: #f9fafb;
      font: 16px/1.5 system-ui, sans-serif;
    }

    video {
      width: 100%;
      height: 100%;
      display: block;
      object-fit: contain;
      background: #000;
    }

    .overlay {
      position: fixed;
      inset: auto auto calc(16px + env(safe-area-inset-bottom)) calc(16px + env(safe-area-inset-left));
      max-width: calc(100vw - 32px - env(safe-area-inset-left) - env(safe-area-inset-right));
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 6px;
      pointer-events: none;
    }

    .overlay p {
      margin: 0;
      padding: 6px 10px;
      border-radius: 6px;
      background: rgb(0 0 0 / 65%);
      color: #f9fafb;
    }

    .playback-time {
      font-variant-numeric: tabular-nums;
    }

    .diagnostics {
      position: fixed;
      inset: 12px 12px auto auto;
      z-index: 2;
      width: min(680px, calc(100vw - 24px));
      max-height: calc(100vh - 24px);
      max-height: calc(100dvh - 24px);
      display: none;
      flex-direction: column;
      box-sizing: border-box;
      padding: 12px;
      border: 1px solid rgb(255 255 255 / 25%);
      border-radius: 8px;
      background: rgb(3 7 18 / 92%);
      color: #f9fafb;
      box-shadow: 0 8px 32px rgb(0 0 0 / 45%);
      pointer-events: auto;
    }

    .debug-mode .diagnostics {
      display: flex;
    }

    .diagnostics header {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
      margin-bottom: 8px;
    }

    .diagnostics h1 {
      margin: 0;
      font-size: 16px;
    }

    .diagnostic-actions {
      display: flex;
      gap: 8px;
    }

    .diagnostics button {
      padding: 5px 9px;
      border: 1px solid rgb(255 255 255 / 30%);
      border-radius: 5px;
      background: #1f2937;
      color: inherit;
      cursor: pointer;
    }

    .diagnostics button:disabled {
      cursor: default;
      opacity: 0.5;
    }

    .diagnostics pre {
      min-height: 0;
      margin: 0;
      overflow: auto;
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      font: 12px/1.45 ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
      user-select: text;
    }
  </style>
</head>
<body>
  <main>
    <video id="video" autoplay muted playsinline></video>
    <div class="overlay">
      <p id="status">Ready.</p>
      <p id="playback-time" class="playback-time">00:00</p>
    </div>
    <aside id="diagnostics" class="diagnostics" aria-label="WebRTC diagnostics">
      <header>
        <h1>r2rtc diagnostics</h1>
        <div class="diagnostic-actions">
          <button id="retry-diagnostics" type="button">Retry</button>
          <button id="select-diagnostics" type="button">Select</button>
        </div>
      </header>
      <pre id="diagnostic-output"></pre>
    </aside>
  </main>
  <script>
    const statusLabel = document.getElementById('status');
    const playbackLabel = document.getElementById('playback-time');
    const video = document.getElementById('video');
    const diagnosticsOutput = document.getElementById('diagnostic-output');
    const retryDiagnostics = document.getElementById('retry-diagnostics');
    const selectDiagnostics = document.getElementById('select-diagnostics');
    const debugMode = new URLSearchParams(window.location.search).get('debug') === '1';
    const diagnosticValues = new Map();
    document.documentElement.classList.toggle('debug-mode', debugMode);
    let currentPeer;
    let reconnectTimer;
    let disconnectedTimer;
    let playbackTimer;
    let playbackStartedAt;
    let retryCount = 0;

    video.muted = true;
    const setStatus = (message) => {
      statusLabel.textContent = message;
      statusLabel.hidden = message.length === 0;
    };

    const setDiagnostic = (label, value) => {
      if (!debugMode) {
        return;
      }
      diagnosticValues.set(label, String(value));
      diagnosticsOutput.textContent = [...diagnosticValues]
        .map(([name, observed]) => `${name}:\n${observed}`)
        .join('\n\n');
    };

    const h264OfferSummary = (sdp) => {
      const lines = sdp.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
      const payloadTypes = new Set(lines.flatMap((line) => {
        const match = line.match(/^a=rtpmap:(\d+)\s+H264\/90000/i);
        return match ? [match[1]] : [];
      }));
      const summary = lines.filter((line) => {
        if (line.startsWith('m=video ')) {
          return true;
        }
        const match = line.match(/^a=(?:rtpmap|fmtp|rtcp-fb):(\d+)/i);
        return match ? payloadTypes.has(match[1]) : false;
      });
      return summary.length === 0 ? 'No H264 payload in local SDP.' : summary.join('\n');
    };

    const videoCapabilities = typeof RTCRtpReceiver !== 'undefined'
      && typeof RTCRtpReceiver.getCapabilities === 'function'
      ? RTCRtpReceiver.getCapabilities('video')
      : undefined;
    const h264Capabilities = videoCapabilities?.codecs
      .filter((codec) => codec.mimeType.toLowerCase() === 'video/h264')
      .map((codec) => [codec.mimeType, codec.clockRate, codec.sdpFmtpLine || '(no fmtp)'].join(' '))
      .join('\n');

    setDiagnostic('captured_at', new Date().toISOString());
    setDiagnostic('location', window.location.href);
    setDiagnostic('referrer', document.referrer || '(none)');
    setDiagnostic('embedded', window.top === window ? 'no' : 'yes');
    setDiagnostic('secure_context', window.isSecureContext);
    setDiagnostic('user_agent', navigator.userAgent);
    setDiagnostic('H264 receiver capabilities', h264Capabilities || 'No H264 receiver capability advertised.');

    selectDiagnostics.addEventListener('click', () => {
      const selection = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(diagnosticsOutput);
      selection?.removeAllRanges();
      selection?.addRange(range);
      selectDiagnostics.textContent = 'Selected — copy now';
    });

    retryDiagnostics.addEventListener('click', () => {
      retryCount = 0;
      void connect();
    });

    const formatPlaybackTime = (seconds) => {
      const wholeSeconds = Math.max(0, Math.floor(seconds));
      const hours = Math.floor(wholeSeconds / 3600);
      const minutes = Math.floor((wholeSeconds % 3600) / 60);
      const remainder = wholeSeconds % 60;
      const clock = [minutes, remainder].map((part) => String(part).padStart(2, '0')).join(':');
      return hours === 0 ? clock : `${String(hours).padStart(2, '0')}:${clock}`;
    };

    const playbackSeconds = () => playbackStartedAt === undefined
      ? 0
      : (performance.now() - playbackStartedAt) / 1000;

    const renderPlaybackTime = () => {
      playbackLabel.textContent = formatPlaybackTime(playbackSeconds());
    };

    const logPlaybackEvent = (event, seconds = playbackSeconds()) => {
      console.info('[r2rtc viewer]', JSON.stringify({
        event,
        at: new Date().toISOString(),
        playback_seconds: Number(seconds.toFixed(3)),
      }));
    };

    const stopPlaybackClock = (event) => {
      const elapsed = playbackSeconds();
      clearInterval(playbackTimer);
      playbackTimer = undefined;
      playbackStartedAt = undefined;
      renderPlaybackTime();
      logPlaybackEvent(event, elapsed);
    };

    const startPlaybackClock = () => {
      if (playbackStartedAt !== undefined) {
        return;
      }
      playbackStartedAt = performance.now();
      renderPlaybackTime();
      playbackTimer = setInterval(renderPlaybackTime, 1000);
      logPlaybackEvent('playing', 0);
    };

    video.addEventListener('playing', () => {
      startPlaybackClock();
      setStatus('');
    });

    const clearDisconnectedTimer = () => {
      clearTimeout(disconnectedTimer);
      disconnectedTimer = undefined;
    };

    const retryDelay = () => Math.min(1000 * (2 ** retryCount), 10000);

    const scheduleReconnect = (message) => {
      if (debugMode) {
        retryDiagnostics.disabled = false;
        setStatus(`${message} Retry manually after copying diagnostics.`);
        setDiagnostic('retry', 'Automatic retry disabled in diagnostic mode.');
        return;
      }
      if (reconnectTimer !== undefined) {
        return;
      }
      clearDisconnectedTimer();
      setStatus(`${message} Retrying...`);
      const delay = retryDelay();
      retryCount += 1;
      reconnectTimer = setTimeout(() => {
        reconnectTimer = undefined;
        void connect();
      }, delay);
    };

    const waitForIceGathering = (peer) => {
      if (peer.iceGatheringState === 'complete') {
        return Promise.resolve();
      }

      return new Promise((resolve, reject) => {
        const cleanup = () => {
          clearTimeout(timeout);
          peer.removeEventListener('icegatheringstatechange', onStateChange);
        };
        const onStateChange = () => {
          if (peer.iceGatheringState === 'complete') {
            cleanup();
            resolve();
          }
        };
        const timeout = setTimeout(() => {
          cleanup();
          reject(new Error('ICE gathering timed out.'));
        }, 5000);
        peer.addEventListener('icegatheringstatechange', onStateChange);
      });
    };

    async function connect() {
      const previousPeer = currentPeer;
      currentPeer = undefined;
      if (previousPeer) {
        previousPeer.close();
      }
      clearDisconnectedTimer();
      video.srcObject = null;
      setStatus(retryCount === 0 ? 'Connecting...' : 'Reconnecting...');
      retryDiagnostics.disabled = true;
      setDiagnostic('attempt_at', new Date().toISOString());

      const peer = new RTCPeerConnection();
      currentPeer = peer;
      peer.addTransceiver('video', { direction: 'recvonly' });
      setDiagnostic('peer.connectionState', peer.connectionState);
      setDiagnostic('peer.iceConnectionState', peer.iceConnectionState);
      peer.addEventListener('connectionstatechange', () => {
        if (peer !== currentPeer) {
          return;
        }
        setDiagnostic('peer.connectionState', peer.connectionState);
        setDiagnostic('peer.iceConnectionState', peer.iceConnectionState);
        switch (peer.connectionState) {
          case 'connected':
            retryCount = 0;
            clearDisconnectedTimer();
            if (video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA && !video.paused) {
              startPlaybackClock();
            }
            logPlaybackEvent('connected');
            setStatus('Waiting for video...');
            break;
          case 'failed':
            stopPlaybackClock('failed');
            scheduleReconnect('WebRTC connection failed.');
            break;
          case 'disconnected':
            stopPlaybackClock('disconnected');
            setStatus('WebRTC disconnected.');
            if (disconnectedTimer === undefined) {
              disconnectedTimer = setTimeout(() => {
                disconnectedTimer = undefined;
                if (peer === currentPeer && peer.connectionState === 'disconnected') {
                  scheduleReconnect('WebRTC connection lost.');
                }
              }, 3000);
            }
            break;
          default:
            break;
        }
      });
      peer.addEventListener('track', (event) => {
        if (peer !== currentPeer) {
          return;
        }
        const [stream] = event.streams;
        if (stream) {
          video.srcObject = stream;
          setDiagnostic('remote track', `${event.track.kind} readyState=${event.track.readyState}`);
          void video.play().catch(() => {
            setStatus('Autoplay was blocked.');
          });
        }
      });

      try {
        const offer = await peer.createOffer();
        await peer.setLocalDescription(offer);
        await waitForIceGathering(peer);
        if (peer !== currentPeer) {
          return;
        }
        const localDescription = peer.localDescription;
        if (!localDescription?.sdp) {
          throw new Error('Local SDP is unavailable.');
        }
        setDiagnostic('local H264 SDP', h264OfferSummary(localDescription.sdp));

        const response = await fetch('/api/webrtc', {
          method: 'POST',
          headers: { 'Content-Type': 'application/sdp' },
          body: localDescription.sdp,
        });
        const responseBody = await response.text();
        setDiagnostic('signaling', `${response.status} ${response.statusText}`.trim());
        if (!response.ok) {
          setDiagnostic('signaling response', responseBody || '(empty body)');
          throw new Error(`Signaling failed: ${response.status}`);
        }

        const answer = responseBody;
        setDiagnostic('answer H264 SDP', h264OfferSummary(answer));
        if (peer !== currentPeer) {
          return;
        }
        await peer.setRemoteDescription({ type: 'answer', sdp: answer });
        if (peer.connectionState !== 'connected') {
          setStatus('Connecting media...');
        }
      } catch (error) {
        if (peer !== currentPeer) {
          return;
        }
        setDiagnostic('error', error instanceof Error ? `${error.name}: ${error.message}` : String(error));
        stopPlaybackClock('signaling_error');
        currentPeer = undefined;
        peer.close();
        scheduleReconnect(error instanceof Error ? error.message : 'Connection failed.');
      }
    }

    window.addEventListener('pagehide', () => {
      clearTimeout(reconnectTimer);
      clearInterval(playbackTimer);
      clearDisconnectedTimer();
      currentPeer?.close();
    });

    void connect();
  </script>
</body>
</html>
"#;
