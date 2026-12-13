(() => {
  const devices = navigator.mediaDevices;
  const getUserMedia = devices?.getUserMedia;
  if (!getUserMedia) return;

  devices.getUserMedia = function (constraints) {
    // WebKitGTK can report a zero sample rate for an unconstrained microphone.
    // MediaRecorder needs a real rate to build the recording pipeline.
    if (constraints?.audio === true && constraints.video === false) {
      return getUserMedia.call(this, {
        ...constraints,
        audio: { sampleRate: { ideal: 48000 } },
      });
    }
    return getUserMedia.apply(this, arguments);
  };
})();
