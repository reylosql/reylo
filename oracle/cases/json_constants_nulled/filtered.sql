select jsonb_agg('x'::text) filter (where id > 5) as none, jsonb_agg(case when id = 1 then 'x' end) as some, jsonb_object_agg(kind, case when id = 1 then 1 end) as held from payment
