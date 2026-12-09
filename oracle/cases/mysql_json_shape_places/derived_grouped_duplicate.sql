select d.a from (select t.name, json_arrayagg(t.id) as name from t group by t.name) d (a, b)
