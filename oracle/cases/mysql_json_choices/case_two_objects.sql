select case when id % 2 = 0 then json_object('id', id, 'ok', id > 2) else json_object('tag', tag, 'code', code) end as doc from entries
