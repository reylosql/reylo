select case when id > 2 then case when ok then jsonb_build_object('yes', id) else jsonb_build_object('no', tag) end else jsonb_build_array(cost) end as doc from item
