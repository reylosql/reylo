select max(coalesce(cast(:a as char), :b)) as c from t0 group by vc
