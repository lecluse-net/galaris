from pathlib import Path
import wave

import pytest

from core.util import AudioEncodingError, encode_audio_mp3


@pytest.mark.asyncio
async def test_encoding_does_not_accept_a_truncated_mp3_at_the_byte_limit(tmp_path: Path) -> None:
    source = tmp_path / "sample.wav"
    with wave.open(str(source), "wb") as recording:
        recording.setparams((1, 2, 16_000, 0, "NONE", "not compressed"))
        recording.writeframes(b"\x00\x00" * 16_000)

    with pytest.raises(AudioEncodingError, match="byte limit"):
        await encode_audio_mp3(source, tmp_path / "sample.mp3", max_bytes=1024)
