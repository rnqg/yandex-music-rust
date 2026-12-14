from pathlib import Path
import sys
import numpy as np


def blocks(directory, layer):
    path = directory / (layer + ".pcm")
    return np.fromfile(path, dtype="<f4").astype(float).reshape(-1, 1764, 2)


def mean(x):
    return x.mean(axis=(1, 2))


def energy(x):
    return mean(x*x)


def context(x, radius):
    ext = np.pad(x, radius, mode="edge")
    return np.lib.stride_tricks.sliding_window_view(ext, 1 + radius*2)


def describe(recording, estimated):
    lead = blocks(recording, "vocals")
    mix = lead + sum(blocks(recording, layer) for layer in ("bass", "drums", "other"))
    vocal = blocks(estimated, "vocals")
    music = mix - vocal
    v, m, x = energy(vocal), energy(music), energy(mix)
    target = energy(lead) >= np.maximum(0.003**2, 0.01*x)
    original = np.sqrt(v/(v+0.0625*m+0.00006))
    loudness = np.log10(v+1e-10)
    fraction = np.log10(v / np.maximum(0.01*x, 0.003**2) + 1e-5).clip(-4, 2)
    cross = mean(vocal*music)/np.sqrt((v+1e-7)*(m+1e-7))
    side = mean((vocal[:,:,0:1]-vocal[:,:,1:2])**2)/(4*v+1e-7)
    high = energy(np.diff(vocal, axis=1))
    brightness = np.log10((high+1e-8)/(v+1e-8)).clip(-3,1)
    peak = np.max(vocal**2, axis=(1,2))
    crest = np.log10(1+peak/(v+1e-7))
    f = context(fraction, 2)
    broad = context(fraction, 6)
    features = np.stack((fraction, loudness.clip(-8,-1), cross, np.abs(cross), side, brightness, crest,
        f.min(1), f.max(1), f.mean(1), broad.mean(1), broad.max(1), np.maximum(fraction,0), original), axis=1)
    return features, target, original, m/(v+1e-7)


def collect(originals, estimates, prefix):
    return [describe(originals / p.name, p) for p in sorted(estimates.glob(prefix+"*")) if p.is_dir()]


def fit(records):
    features, target, _, _ = [np.concatenate(v) for v in zip(*records)]
    center = features.mean(axis=0)
    scale = np.maximum(0.03,features.std(axis=0))
    x = np.column_stack((np.ones(len(features)), (features-center)/scale))
    beta = np.zeros(x.shape[1])
    ridge = np.eye(len(beta))*len(x)*0.001
    ridge[0,0] = 0.0
    for _ in range(24):
        p = 1/(1+np.exp(-np.clip(x@beta,-40,40)))
        hessian = (x.T*(p*(1-p))) @ x + ridge
        delta = np.linalg.solve(hessian,x.T@(p-target)+ridge@beta)
        beta -= delta
        if np.max(np.abs(delta))<1e-7:
            break
    weights = beta[1:]/scale
    return np.r_[beta[0]-weights@center,weights]


def activity(x,p,old,residual):
    unique=1-np.clip((abs(x[:,2])-0.18)/0.42,0,1)
    def smooth(a,b,t):
        u=np.clip((t-a)/(b-a),0,1)
        return u*u*(3-2*u)
    spill=smooth(0.60,0.94,abs(x[:,2]))*smooth(0.04,0.24,residual)
    return np.minimum(p,old+unique*0.19)*(0.50+unique*0.5)*(1-spill)

def assess(records, weights):
    x, truth, old, residual = [np.concatenate(v) for v in zip(*records)]
    p = 1/(1+np.exp(-np.clip(weights[0]+x@weights[1:],-40,40)))
    for name,pred in (("current",old),("ratio",x[:,0]>=0),("classifier",activity(x,p,old,residual))):
        y = pred>=0.5
        tp = sum(y & truth)
        fp = sum(y & ~truth)
        fn = sum(~y & truth)
        print(name,len(y),int(tp),int(fp),int(fn),round(2*tp/max(1,2*tp+fp+fn),5),round(np.mean((pred.astype(float)-truth)**2),6))


def main(root):
    train = collect(root/"references",root/"estimates","a")+collect(root/"backings",root/"recovered","a")
    weights = fit(train)
    print("["+", ".join(str(np.float32(v)) for v in weights)+"]")
    for inputs, outputs in (("references","estimates"),("backings","recovered")):
        assess(collect(root/inputs,root/outputs,"b"),weights)


if __name__=="__main__":
    main(Path(sys.argv[1]))
