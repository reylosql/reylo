with x (a, b) as (select d.payload, jsonb_build_object('n', d.id) as payload from dags d) select * from x
