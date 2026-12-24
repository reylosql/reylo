select case when id = 1 then jsonb_build_object('s', slug) else jsonb_build_object('s', 'N/A') end as doc from item
