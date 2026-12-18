# OpenLens offline bundle

Extract the full archive. Run these commands from the extracted directory.
In Windows PowerShell, use `.\openlens.exe` in place of `./openlens`.

```sh
./openlens --index ./data --offline init
./openlens --index ./data --offline index add ./photos --recursive
./openlens --index ./data --offline serve --web-dir ./web
```

Open the numeric loopback address printed by the server. Choose an image in the
browser, or query the same index from the terminal.

```sh
./openlens --index ./data --offline search ./query.png --intent exact
```

Video ingest uses a separately installed FFmpeg and FFprobe. Model-backed
search requires licensed model artifacts and a compatible ONNX Runtime.
See the [OpenLens setup and usage guide](https://github.com/JoseLuizjl/OpenLens/blob/main/README.md).
