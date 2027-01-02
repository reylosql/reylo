select id, max(greatest(:a, least(:b, :c))) over () as c from t0
