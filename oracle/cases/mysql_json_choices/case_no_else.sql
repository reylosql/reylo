select case when id > 2 then json_object('id', id) when id > 1 then json_array(tag) end as doc from entries
