select case when id > 1 then json_object('a', id) else '{}' end as doc from entries
