select d.a, d.b from (select t.name, json_object('x', 1) as name from t) d (a, b)
