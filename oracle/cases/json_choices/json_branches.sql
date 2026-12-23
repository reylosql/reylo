select case when id > 1 then json_build_object('n', id) else json_build_array(tag) end as doc from item
