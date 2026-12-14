import json
import zlib
from pathlib import Path
from urllib.request import urlopen


MANIFESTS = (
    ("fcensor-data/FkCensorData", "7f8dc3bf5fa5e07b29b9355f96f5c2d2400cbda7", "list_v2.json"),
    ("Hazzz895/FckCensorData", "10187b7af56f311fe141a3c9b75483798bf0f589", "list_v2.json"),
    ("gagayhhad-tech/ym-liberty-db", "d4d206511a858dfa814cef188da7686fa633a842", "list.json"),
    ("obamalolka-oss/FkCensor-Safari", "b9f993bed0aad46a2465c8ded2061cccfe9579f8", "data/seed-catalog.json"),
)


def seed(manifests):
    for manifest in manifests:
        if isinstance(manifest.get("sources"), list):
            manifest["sources"] = [
                {k: v for k, v in source.items() if k in ("tracksStorages", "tracks", "albums")}
                for source in manifest["sources"]
            ]
    data = json.dumps(manifests, ensure_ascii=False, separators=(",", ":")).encode()
    return zlib.compress(data, level=9)


def main():
    manifests = []
    for repo, revision, path in MANIFESTS:
        with urlopen(f"https://raw.githubusercontent.com/{repo}/{revision}/{path}", timeout=30) as response:
            manifests.append(json.load(response))
    target = Path(__file__).resolve().parents[1] / "src/anticensor/seed.json.zlib"
    target.write_bytes(seed(manifests))


if __name__ == "__main__":
    main()
