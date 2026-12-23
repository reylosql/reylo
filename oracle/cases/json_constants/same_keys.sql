select case when id = 1 then jsonb_build_object('state', 'on', 'id', id) else jsonb_build_object('state', 'off', 'id', id) end as doc from payment
