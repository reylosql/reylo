select case when id > 1 then json_object('a', 1, 'a', id) else json_array(name) end as doc from users
