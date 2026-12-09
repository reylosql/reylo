with c (a, b) as (select t.name, json_object('x', 1) as name from t) select * from c
