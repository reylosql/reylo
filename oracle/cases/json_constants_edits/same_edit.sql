select case when id = 1 then jsonb_build_object('v', 1, 'p', to_jsonb(p) - 'id') else jsonb_build_object('v', 2, 'p', to_jsonb(p) - 'id') end as doc from payment p
