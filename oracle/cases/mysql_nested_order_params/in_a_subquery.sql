select (select group_concat(vc order by :p) from t0) as g
