select case when id = 1 then jsonb_build_object('n', id) else raw end as doc from item
