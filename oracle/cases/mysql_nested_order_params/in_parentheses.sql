select group_concat(vc order by id, (:p) desc separator ';') as g from t0
