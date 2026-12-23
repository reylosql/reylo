select coalesce(case when id > 1 then json_object('a', id) end, json_array(id)) as doc from entries
