select max(coalesce(vc, :a, :b)) as c from t0 group by id
