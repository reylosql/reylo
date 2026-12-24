with recursive t(k, d) as (select 1, json_object('a', 1) union all select k + 1, json_object('b', json(d)) from t where k < 3) select json(d) as x, json(d) as y, json_object('v', json(d)) as z from t
