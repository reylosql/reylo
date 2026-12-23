select jsonb_build_object('pick', case when id > 2 then jsonb_build_object('n', id) when id > 1 then null else jsonb_build_array(tag) end, 'id', id) as doc from item
