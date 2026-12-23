select case when id = 1 then jsonb_build_object('n', id) when id = 2 then 'null'::jsonb else jsonb_build_array(tag, qty) end as doc from item
