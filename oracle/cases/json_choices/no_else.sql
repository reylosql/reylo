select case when id = 1 then jsonb_build_object('n', id) when id > 2 then jsonb_build_object('note', note) end as doc from item
