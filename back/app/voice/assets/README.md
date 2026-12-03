# Silero Voice Activity Detector weights

`ggml-silero-v6.2.0.bin` is the unmodified model used by Galaris's existing
Python detector. It came from the `pysilero_vad/ggml-silero-v6.2.0.bin` entry
of the `pysilero-vad==3.4.0` wheel pinned in `back/uv.lock`. The manylinux
x86_64 wheel's SHA-256 is
`71306d5e6f2d9a72be90fdc37c7f95cfacdec12c340464a6d672aebc97d55195`.
The 885,098-byte model's SHA-256 is
`2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987`.

The [Silero v6.2 model](https://github.com/snakers4/silero-vad/tree/v6.2)
and the [pysilero-vad package](https://github.com/rhasspy/pysilero-vad/tree/v3.4.0)
are distributed under MIT. This directory retains the [Silero notice](LICENSE-silero-vad.txt)
and the [notice from the wheel](LICENSE-pysilero-vad.txt).

The native binary embeds the weights and checks their digest on first use.
It does not load the Python extension, GGML libraries, or any downloaded model.
