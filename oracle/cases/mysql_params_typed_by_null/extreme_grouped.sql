select max(coalesce(:a, :b)) as c from t0 group by vc
