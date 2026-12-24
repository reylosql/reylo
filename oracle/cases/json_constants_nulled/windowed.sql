select id, jsonb_agg('x'::text) filter (where id > 1) over (order by id) as a, jsonb_build_object('w', lag('y'::text) over (order by id), 'k', 'z') as b from payment
