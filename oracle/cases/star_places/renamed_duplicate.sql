select x.a, x.b from (select d.payload, jsonb_build_object('n', d.id) as payload from dags d) x (a, b)
