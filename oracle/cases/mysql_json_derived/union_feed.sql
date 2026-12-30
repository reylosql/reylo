select f.id, f.item from (select id, json_object('kind', 'post', 'title', title) as item from posts union all select id, json_object('kind', 'user', 'name', name, 'role', role) as item from users) f
