import hashlib,sys,math
import duckdb
import numpy as np
def dataset(files):
    sql="""select mix_id,track_id_prev,track_id_next, mix_cue_out_beat_prev-mix_cue_in_beat_next as beats,
mix_cue_out_time_prev-mix_cue_in_time_next as duration, matched_time_track_prev/matched_beats_prev as period_a, matched_time_track_next/matched_beats_next as period_b,
track_cue_in_beat_next as cue, track_cue_out_beat_prev as ending, match_rate_prev,match_rate_next
from dj where least(match_rate_next,match_rate_prev)>=0.8 and least(matched_beats_prev,matched_beats_next)>=64 and beats between 2 and 96 and duration between 1 and 45 and duration/beats between 0.30 and 0.95 and period_a between 0.30 and 0.95 and period_b between 0.30 and 0.95"""
    db=duckdb.connect(":memory:")
    db.read_parquet(files).create_view("dj")
    training=[]
    testing=[]
    for mix,track1,track2,beats,seconds,p,q,*_ in db.sql(sql).fetchall():
        if not (0.30<=seconds/beats<=0.95):
            continue
        x=testing if int(hashlib.sha256(str(mix).encode()).hexdigest(),16)%5==0 else training
        x.append((p,q,mix,track1,track2))
    return training, testing

edges=np.array([.008,.02,.04,.06,.10,.16,.24])
def histogram(rows):
    a,b,mix,*_=zip(*rows)
    a=np.asarray(a)
    b=np.asarray(b)
    def bins(x,y):
        return np.bincount(np.searchsorted(edges,np.abs(np.log(x/y))),minlength=len(edges)+1)
    positives=bins(a,b)
    neg=np.zeros(len(edges)+1)
    for k in range(1,len(a)):
        valid=np.array(mix)!=np.roll(mix,k)
        neg+=bins(a[valid],np.roll(b,k)[valid])
    return positives,neg*(len(rows)/neg.sum())
def evaluate(train,test):
    seen={t for _,_,_,x,y in train for t in (x,y)}
    test=[r for r in test if not seen.intersection(r[3:])]
    if any(len({row[2] for row in fold})<2 for fold in (train,test)):
        raise ValueError("Both splits require two independent DJ sets")
    p,n=histogram(train)
    logits=np.log((p+2)/(n+2))
    knots=np.array([.004,.014,.030,.050,.080,.130,.200,.280])
    a,b,mix,*_=zip(*test)
    gap=np.abs(np.log(np.divide.outer(a,b)))
    prior=np.interp(gap,knots,logits)
    pos=np.diag(prior)
    neg=np.sort(prior[np.not_equal.outer(mix,mix)])
    loss=0.5*(np.logaddexp(0,-pos).mean()+np.logaddexp(0,neg).mean())
    rank=np.searchsorted(neg,pos,side="left")+np.searchsorted(neg,pos,side="right")
    print("counts",len(train),len(test),len(set(k for _,_,k,_,_ in train)),len(set(mix)))
    print("positive counts",p,"weighted negative counts",n)
    print("knots",knots)
    print("logits",logits)
    print("balanced log loss",math.log(2),loss)
    print("auroc",rank.mean()/(2*len(neg)))
if __name__=="__main__":
    if not sys.argv[1:]:
        raise SystemExit("Pass parquet files from djmix/transitions as arguments")
    evaluate(*dataset(sorted(sys.argv[1:])))
