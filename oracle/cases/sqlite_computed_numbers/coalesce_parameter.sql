select coalesce(1.50 + null, :p, cast(:q as numeric)) as c from t
