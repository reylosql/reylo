select jsonb_build_object('id', id, 'doc', case when id % 2 = 0 then jsonb_build_object('n', id) || jsonb_build_object('qty', qty) else jsonb_agg(tag) over (order by id) end) as doc from item
