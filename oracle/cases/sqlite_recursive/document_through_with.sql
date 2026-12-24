with recursive t(k, d) as (select 1, json_object('a', 1) union all select k + 1, json_object('b', json(d)) from t where k < 3), c as (select k, d from t) select json(c.d) as x, json(c.d) as y from c
