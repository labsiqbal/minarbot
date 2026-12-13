const run = document.querySelector("#run");
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const timeout = async (promise, ms, message) => {
    let timer;
    try {
        return await Promise.race([
            promise,
            new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(message)), ms); })
        ]);
    } finally {
        clearTimeout(timer);
    }
};
const request = async (path, options) => {
    const response = await fetch(path, options);
    if (!response.ok) throw new Error(path + ": HTTP " + response.status + " " + await response.text());
    return response;
};
const until = async (test, message) => {
    for (let tries = 0; tries < 80; tries++) {
        const result = await test();
        if (result) return result;
        await sleep(100);
    }
    throw new Error(message);
};

async function audible(play) {
    await request("/monitor/start", {method: "POST"});
    let detail, peak;
    try {
        detail = await play();
    } finally {
        peak = await (await request("/monitor/end", {method: "POST"})).json();
    }
    if (peak < 128) throw new Error("No decoded audio on playback sink, PCM peak " + peak);
    return detail + ", PCM peak " + peak;
}

async function playback(path, video) {
    const media = document.createElement(video ? "video" : "audio");
    document.body.append(media);
    media.src = path;
    const playing = async () => {
        await timeout(media.play(), 8000, "play() did not settle");
        await until(() => media.currentTime >= 0.8, "Playback clock did not advance");
        if (video && (!media.videoWidth || !media.getVideoPlaybackQuality().totalVideoFrames))
            throw new Error("No video frame decoded");
        return media.currentTime.toFixed(2) + " s" +
            (video ? ", " + media.getVideoPlaybackQuality().totalVideoFrames + " frames" : "");
    };
    try {
        return await audible(playing);
    } catch (error) {
        throw new Error(String(error) + (media.error ? " (" + media.error.code + ": " + media.error.message + ")" : ""));
    } finally {
        media.pause();
        media.removeAttribute("src");
        media.load();
        media.remove();
    }
}

function wav(decoded) {
    const rate = 16000;
    const frames = Math.floor(decoded.duration * rate);
    const buffer = new ArrayBuffer(44 + frames * 2);
    const data = new DataView(buffer);
    for (const [offset, tag] of [[0, "RIFF"], [8, "WAVEfmt "], [36, "data"]])
        for (let i = 0; i < tag.length; i++) data.setUint8(offset + i, tag.charCodeAt(i));
    data.setUint32(4, buffer.byteLength - 8, true);
    data.setUint32(16, 16, true);
    data.setUint16(20, 1, true);
    data.setUint16(22, 1, true);
    data.setUint32(24, rate, true);
    data.setUint32(28, rate * 2, true);
    data.setUint16(32, 2, true);
    data.setUint16(34, 16, true);
    data.setUint32(40, frames * 2, true);
    const channels = Array.from({length: decoded.numberOfChannels}, (_, i) => decoded.getChannelData(i));
    for (let frame = 0; frame < frames; frame++) {
        const index = Math.floor(frame * decoded.sampleRate / rate);
        const sample = channels.reduce((sum, channel) => sum + channel[index], 0) / channels.length;
        data.setInt16(44 + frame * 2, Math.max(-1, Math.min(1, sample)) * 32767, true);
    }
    return buffer;
}

async function microphone() {
    try {
        return await timeout(navigator.mediaDevices.getUserMedia({audio: true, video: false}),
            12000, "Microphone permission or stream timed out");
    } catch (error) {
        const devices = await navigator.mediaDevices.enumerateDevices();
        throw new Error(String(error) + " (devices: " + devices.map(device => device.kind).join(", ") + ")");
    }
}

async function dictation() {
    const choices = ["audio/webm;codecs=opus", "audio/ogg;codecs=opus", "audio/mp4"];
    const supported = choices.filter(type => MediaRecorder.isTypeSupported(type));
    if (!supported.length) throw new Error("No supported recording MIME type");
    let stream;
    try {
        stream = await microphone();
    } catch (error) {
        const formats = Object.fromEntries(choices.map(type => [
            type, {status: supported.includes(type) ? "blocked" : "unsupported"}
        ]));
        return {status: "fail", error: String(error), selected: supported[0], formats};
    }
    const record = async mimeType => {
        const recorder = new MediaRecorder(stream, {mimeType, audioBitsPerSecond: 64000});
        const chunks = [];
        const firstChunk = new Promise(resolve => {
            recorder.ondataavailable = event => {
                if (event.data.size) {
                    chunks.push(event.data);
                    resolve();
                }
            };
        });
        const stopped = new Promise((resolve, reject) => {
            recorder.onstop = resolve;
            recorder.onerror = event => reject(event.error);
        });
        recorder.start(1000);
        try {
            const capture = Promise.race([firstChunk, stopped.then(() => {
                throw new Error("MediaRecorder stopped before its first chunk");
            })]);
            await timeout(capture, 6000, "MediaRecorder did not deliver its first chunk");
            await sleep(1100);
        } finally {
            if (recorder.state !== "inactive") recorder.stop();
        }
        await timeout(stopped, 5000, "MediaRecorder did not stop");
        const blob = new Blob(chunks, {type: recorder.mimeType});
        if (!blob.size) throw new Error("MediaRecorder returned an empty blob");
        const context = new AudioContext();
        try {
            const decoded = await timeout(context.decodeAudioData(await blob.arrayBuffer()),
                6000, "Recorded audio did not decode");
            const response = await request("/api/voice/transcribe", {
                method: "POST",
                headers: {"Content-Type": "audio/wav", "x-voice-version": "media-fixture"},
                body: wav(decoded)
            });
            const receipt = await response.json();
            return blob.size + " recorded bytes, server accepted " + receipt.bytes + " WAV bytes";
        } finally {
            await context.close();
        }
    };
    const details = {};
    try {
        for (const type of choices)
            details[type] = supported.includes(type) ? await outcome(() => record(type)) : {status: "unsupported"};
    } finally {
        stream.getTracks().forEach(track => track.stop());
    }
    return {status: details[supported[0]].status, selected: supported[0], formats: details};
}

async function conversation() {
    const sender = new RTCPeerConnection();
    const receiver = new RTCPeerConnection();
    const audio = document.createElement("audio");
    let stream;
    audio.autoplay = true;
    document.body.append(audio);
    try {
        const channel = sender.createDataChannel("oai-events");
        stream = await microphone();
        const message = new Promise(resolve => {
            receiver.ondatachannel = event => event.channel.onmessage = incoming => resolve(incoming.data);
            channel.onopen = () => channel.send("media probe");
        });
        const remoteTrack = new Promise(resolve => {
            receiver.ontrack = event => {
                audio.srcObject = event.streams[0];
                resolve(event.track);
            };
        });
        for (const track of stream.getAudioTracks()) sender.addTrack(track, stream);
        const forward = (from, to) => {
            const pending = [];
            const errors = [];
            const add = candidate => to.addIceCandidate(candidate).catch(error => errors.push(error.message));
            from.onicecandidate = event => {
                if (!event.candidate) return;
                if (to.remoteDescription) add(event.candidate);
                else pending.push(event.candidate);
            };
            return {flush: () => Promise.all(pending.splice(0).map(add)), errors};
        };
        const offerIce = forward(sender, receiver);
        const answerIce = forward(receiver, sender);
        await sender.setLocalDescription(await sender.createOffer());
        await receiver.setRemoteDescription(sender.localDescription);
        await offerIce.flush();
        await receiver.setLocalDescription(await receiver.createAnswer());
        await sender.setRemoteDescription(receiver.localDescription);
        await answerIce.flush();
        if (!/a=rtpmap:\d+ opus\/48000/i.test(receiver.localDescription.sdp))
            throw new Error("Opus missing from SDP answer");
        if ((await timeout(remoteTrack, 6000, "No remote track")).kind !== "audio")
            throw new Error("Remote track was not audio");
        return await audible(async () => {
            await timeout(audio.play(), 8000, "Remote audio did not start");
            const stats = await until(async () => {
                const reports = Array.from((await receiver.getStats()).values());
                const inbound = reports.find(report => report.type === "inbound-rtp" &&
                    (report.kind === "audio" || report.mediaType === "audio"));
                if (!(inbound?.packetsReceived > 10) || audio.currentTime < 0.4) return null;
                const codec = reports.find(report => report.id === inbound.codecId);
                if (codec && codec.mimeType.toLowerCase() !== "audio/opus")
                    throw new Error("Negotiated " + codec.mimeType + " instead of Opus");
                return inbound;
            }, "No received audio RTP or playback clock, ICE " + [...offerIce.errors, ...answerIce.errors].join("; "));
            if (await timeout(message, 5000, "No data channel message") !== "media probe")
                throw new Error("Unexpected data channel message");
            return stats.packetsReceived + " audio RTP packets and data channel message received";
        });
    } finally {
        audio.pause();
        audio.srcObject = null;
        audio.remove();
        receiver.close();
        sender.close();
        stream?.getTracks().forEach(track => track.stop());
    }
}

async function listen() {
    if (!window.speechSynthesis || !window.SpeechSynthesisUtterance)
        throw new Error("SpeechSynthesis API unavailable");
    const voices = await until(() => {
        const voices = speechSynthesis.getVoices();
        return voices.length && voices;
    }, "SpeechSynthesis returned zero voices");
    return await audible(async () => {
        const utterance = new SpeechSynthesisUtterance("Minarbot can read this reply aloud.");
        try {
            await timeout(new Promise((resolve, reject) => {
                utterance.onend = resolve;
                utterance.onerror = event => reject(new Error(event.error));
                speechSynthesis.speak(utterance);
            }), 10000, "SpeechSynthesis did not finish");
        } finally {
            speechSynthesis.cancel();
        }
        return voices.length + " voices, utterance ended";
    });
}

async function attachments() {
    const formats = {};
    for (const path of ["mp3", "wav", "ogg-vorbis", "ogg-opus", "m4a", "mp4", "mov", "mp4-hevc", "webm-vp8", "webm-vp9", "webm-av1"]) {
        const video = /^(mp4|mov|webm)/.test(path);
        formats[path] = await outcome(() => playback("/attachment/" + path, video));
    }
    return {status: Object.values(formats).every(result => result.status === "pass") ? "pass" : "fail", formats};
}

async function outcome(probe) {
    try {
        const result = await probe();
        return typeof result === "string" ? {status: "pass", evidence: result} : result;
    } catch (error) {
        return {status: "fail", error: String(error)};
    }
}

const probes = [
    ["tutorial", () => playback("/tutorial.mp4", true)],
    ["dictation", dictation],
    ["live conversation", conversation],
    ["read aloud", listen],
    ["attachments", attachments]
];
let next = 0;
run.onclick = async () => {
    run.disabled = true;
    const [name, probe] = probes[next++];
    const result = await outcome(probe);
    run.disabled = next === probes.length;
    run.textContent = run.disabled ? "Finished" : "Run " + probes[next][0];
    await request("/result", {
        method: "POST",
        headers: {"Content-Type": "application/json"},
        body: JSON.stringify({name, ...result})
    });
};
request("/ready", {method: "POST"});
