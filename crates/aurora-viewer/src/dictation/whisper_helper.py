# Agent Chat dictation: the local Whisper transcriber the viewer starts
# (crates/aurora-viewer/src/dictation.rs). It runs on this computer only:
# nothing is written to disk and nothing is sent over the network.
#
# Started as `<python> -I -c <this file> <model> <language> <prompt>`.
# The model is loaded once, then for each clip:
#   viewer -> helper: "<n>\n" then n little-endian f32 samples, 16 kHz mono
#   helper -> viewer: one JSON line, {"text": ...} or {"error": ...}
# The first line out is {"ready": true} (or {"error": ...}) once the model
# is loaded. End of input ends the helper.
import json
import sys
import warnings

warnings.filterwarnings("ignore")
out = sys.stdout
sys.stdout = sys.stderr  # whatever whisper prints stays off the protocol


def send(obj):
    out.write(json.dumps(obj) + "\n")
    out.flush()


try:
    import numpy as np
    import whisper

    model_name = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1] else "small.en"
    language = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
    prompt = sys.argv[3] if len(sys.argv) > 3 and sys.argv[3] else None
    model = whisper.load_model(model_name)
except Exception as e:  # noqa: BLE001 - the viewer shows why
    send({"error": f"{type(e).__name__}: {e}"})
    sys.exit(1)
send({"ready": True})

stdin = sys.stdin.buffer
while True:
    line = stdin.readline()
    if not line:
        break
    try:
        n = int(line.strip())
        raw = stdin.read(n * 4)
        if len(raw) != n * 4:
            break
        audio = np.frombuffer(raw, dtype="<f4").astype(np.float32)
        result = model.transcribe(
            audio,
            language=language,
            fp16=False,
            temperature=0.0,
            condition_on_previous_text=False,
            initial_prompt=prompt,
        )
        text = " ".join(
            s["text"].strip()
            for s in result.get("segments", [])
            if s.get("no_speech_prob", 0.0) < 0.6 or s.get("avg_logprob", 0.0) > -0.5
        ).strip()
        send({"text": text})
    except Exception as e:  # noqa: BLE001
        send({"error": f"{type(e).__name__}: {e}"})
