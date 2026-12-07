"""Bounded local audio encoding for model inputs."""

import asyncio
from pathlib import Path


class AudioEncodingError(ValueError):
    """The audio cannot be sent as a complete MP3 within the input limits."""


async def encode_audio_mp3(source: Path, destination: Path, *, max_bytes: int) -> int:
    """Encode the first audio track at 96 kbit/s without downmixing stereo to mono."""
    process = await asyncio.create_subprocess_exec(
        "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-protocol_whitelist", "file,pipe",
        "-format_whitelist", "wav,mp3,aiff,aac,ogg,flac,mov,matroska,webm,caf,amr,asf,au,ape,ac3,eac3,tta,wv",
        "-max_alloc", "64000000", "-threads", "1", "-i", str(source), "-map", "0:a:0",
        "-map_metadata", "-1", "-map_chapters", "-1", "-c:a", "libmp3lame", "-b:a", "96k",
        "-fs", str(max_bytes + 1), "-f", "mp3", str(destination),
        stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL,
    )
    try:
        async with asyncio.timeout(120):
            await process.wait()
    except TimeoutError as exc:
        raise AudioEncodingError("Audio conversion timed out.") from exc
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()
    if process.returncode or not destination.is_file():
        raise AudioEncodingError("Audio could not be decoded and converted to MP3.")
    size = destination.stat().st_size
    # FFmpeg can stop at -fs successfully, so never forward an output that hit the cap.
    if not 0 < size <= max_bytes:
        raise AudioEncodingError("Encoded audio exceeds the byte limit or is empty.")
    return size
