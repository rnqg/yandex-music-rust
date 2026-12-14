import sys
import numpy as np


def data(path):
    with open(path, encoding="utf-8") as source:
        rows = [line.split()[1:] for line in source if line.startswith("KEY ")]
    values = np.asarray(rows, dtype=float)
    ids, labels, sections, baseline, production = values[:, :5].astype(int).T
    chroma = values[:, 5:].reshape(-1, 2, 12)
    centered = chroma - chroma.mean(axis=-1, keepdims=True)
    features = centered / np.maximum(0.13, np.linalg.norm(centered, axis=-1, keepdims=True))
    rotations = np.stack([np.roll(features, -k, axis=-1) for k in range(12)], axis=1)
    return ids, labels, sections, baseline, production, rotations.reshape(len(rows), 12, 24)


def train(x, y, section):
    mode = y // 12
    weights = np.where(section == 0, 1.0, 0.1)
    weights /= np.bincount(mode, weights=weights)[mode] * 2
    params = np.zeros((2, x.shape[-1]))
    for _ in range(1800):
        scores = (x @ params.T).transpose(0, 2, 1).reshape(-1, 24)
        exp = np.exp(scores - scores.max(axis=1, keepdims=True))
        error = exp / exp.sum(axis=1, keepdims=True)
        error[np.arange(len(y)), y] -= 1
        error *= weights[:, None]
        gradient = np.einsum("nmk,nkf->mf", error.reshape(-1, 2, 12), x)
        params -= 0.48 * (gradient + 0.002 * params)
    return params


def evaluate(labels, prediction):
    print("sample count", len(labels), "correct", sum(prediction == labels),
          "abstain", sum(prediction == 24), "major correct", sum((prediction == labels) & (labels < 12)),
          "of", sum(labels < 12))


def main(path):
    ids, labels, section, baseline, production, x = data(path)
    held = ids % 4 == 0
    assert len(set(ids)) == sum(section == 0)
    params = train(x[~held], labels[~held], section[~held])
    for row in params:
        print("[" + ", ".join(f"{p:.6f}" for p in row) + "],")
    logits = (x @ params.T).transpose(0, 2, 1).reshape(-1, 24)
    inferred = logits.argmax(axis=1)
    for mask in (held & (section == 0), held & (section > 0)):
        for name, result in [("classic", baseline), ("model", inferred), ("deployed", production)]:
            print(name, end=" ")
            evaluate(labels[mask], result[mask])


if __name__ == "__main__":
    main(sys.argv[1])
