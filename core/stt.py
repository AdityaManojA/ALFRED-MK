"""Offline speech-to-text engines.

Two backends share a small surface so the pipeline can pick one at runtime:
:class:`WhisperSTT` transcribes a whole utterance with faster-whisper, and
:class:`VoskSTT` does streaming recognition with Vosk. Heavy dependencies are
imported lazily inside each constructor, so importing this module never pulls in
a model or a native library that may not be installed.
"""
import json

import numpy as np


class WhisperSTT:
    """Offline transcription using faster-whisper."""

    def __init__(self, model_name: str = "base", language: str | None = None):
        """Load the faster-whisper model on CUDA or CPU, downloading it once if needed."""
        from faster_whisper import WhisperModel

        self.language = language
        device, compute_type = "cpu", "int8"
        try:
            import torch
            if torch.cuda.is_available():
                device, compute_type = "cuda", "float16"
        except Exception:
            pass
        self.model = WhisperModel(model_name, device=device, compute_type=compute_type)

    def transcribe(self, audio) -> str:
        """Transcribe a float32 mono 16 kHz numpy array. Returns transcript string."""
        samples = np.asarray(audio, dtype=np.float32)
        segments, _info = self.model.transcribe(
            samples,
            language=self.language,
            beam_size=1,
            vad_filter=True,
        )
        return "".join(seg.text for seg in segments).strip()


class VoskSTT:
    """Streaming transcription using Vosk."""

    def __init__(self, model_path: str | None = None, language: str = "en-us"):
        """Load a Vosk model (from path or by language) and create a 16 kHz recognizer."""
        from vosk import Model, KaldiRecognizer

        self.sample_rate = 16000
        if model_path:
            self._model = Model(model_path)
        else:
            self._model = Model(lang=language)
        self._rec = KaldiRecognizer(self._model, self.sample_rate)
        self._rec.SetWords(False)

    def process_chunk(self, audio_bytes):
        """Feed raw int16 LE PCM bytes. Returns (text, is_final)."""
        if self._rec.AcceptWaveform(audio_bytes):
            text = json.loads(self._rec.Result()).get("text", "")
            return text.strip(), True
        partial = json.loads(self._rec.PartialResult()).get("partial", "")
        return partial.strip(), False

    def transcribe(self, audio) -> str:
        """Transcribe a whole utterance (float32 mono 16 kHz array) in one pass."""
        samples = np.asarray(audio, dtype=np.float32)
        pcm = (np.clip(samples, -1.0, 1.0) * 32767.0).astype(np.int16).tobytes()
        self._rec.AcceptWaveform(pcm)
        text = json.loads(self._rec.FinalResult()).get("text", "")
        return text.strip()
