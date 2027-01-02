select vc, min(if(vb is null, :missing, :found)) as c from t0 group by vc
