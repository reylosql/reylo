select case when id < 3 then jsonb_build_object('cost', cost, 'n', id) else jsonb_build_object('cost', cost, 'note', note) end as doc from item
